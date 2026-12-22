#[cfg(any(target_os = "linux", target_os = "macos"))]
mod password_fido;
mod route;
use route::*;
pub use route::{DohProvider, SshRouteKind};
use crate::{NegotiatedSshAlgorithms, SshRouteProfile, SshAddress, RouteSelection};
use polar_connect_race::{Race, StartPolicy, SelectionPolicy};
mod race;
#[cfg(unix)]
mod managed;
use race::*;
mod diagnostics;
use diagnostics::{
    append_recovery_trace, flush_recovery_trace, record_recovery_trace, record_startup_failure,
};
mod process;
use polar_local_access_runtime::socket_readiness;
use process::{wait_for_master_exit, OpenSshBackend};

use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    fmt,
    fs::{self, OpenOptions},
    future::Future,
    io::{self, Write},
    net::Ipv4Addr,
    path::{Path, PathBuf},
    pin::Pin,
    process::Stdio,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex as StdMutex, Weak,
    },
    time::{Duration, Instant as StdInstant},
};

use futures_util::FutureExt;
use crate::{lease::OpenSshLease, SshTransportGeneration as SshTransportGenerationV1, SshConnectionLease};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::{
    process::Command,
    sync::{broadcast, oneshot, watch, Mutex},
    task::JoinHandle,
    time::Instant,
};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};

const RECEIPT_NAME: &str = "ownership.json";
const RECOVERY_TRACE_NAME: &str = "recovery-trace.v1.json";
const RECOVERY_TRACE_CAPACITY: usize = 100;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(crate::AgentSource::HANDSHAKE_SECS);
const CHECK_TIMEOUT: Duration = Duration::from_secs(2);
const LAN_CANDIDATE_TIMEOUT: Duration = Duration::from_millis(750);
const MAX_CONTROL_SOCKET_PATH_LEN: usize = 103;
const OPENSSH_TEMP_SUFFIX_BUDGET: usize = 24;
const STABLE_CONNECTION_RESET: Duration = Duration::from_secs(30);
const ROUTE_AUDIT_INTERVAL: Duration = Duration::from_secs(5 * 60);
const LAN_UPGRADE_HOLDOFF: Duration = Duration::from_secs(60);
const OLD_ROUTE_RETIRE_GRACE: Duration = Duration::from_millis(1_250);

#[cfg(not(test))]
const SUPERVISOR_REARM_DELAY: Duration = Duration::from_secs(1);
const RETRY_DELAYS: [Duration; 6] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(5),
];

type CheckFuture<'a> = Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>>;
type ResolveFuture<'a> = Pin<Box<dyn Future<Output = io::Result<ResolvedWanRoute>> + Send + 'a>>;

trait OwnedMaster: Send {
    fn pid(&self) -> u32;
    fn is_alive(&mut self) -> io::Result<bool>;
    fn exit_notification(&self) -> watch::Receiver<bool>;
    fn negotiated_algorithms(&self) -> watch::Receiver<NegotiatedSshAlgorithms> {
        watch::channel(NegotiatedSshAlgorithms::default()).1
    }
    fn exit_report(&self) -> Option<process::MasterExitReport> {
        None
    }
}

trait SshMasterBackend: Send + Sync {
    fn same_account<'a>(&'a self, current:crate::SshEndpoint,candidate:crate::SshEndpoint)->CheckFuture<'a>;
    fn spawn_master(&self, spec: &MasterSpec) -> io::Result<Box<dyn OwnedMaster>>;
    fn check_master<'a>(&'a self, spec: &'a MasterSpec) -> CheckFuture<'a>;
}

#[derive(Debug, Clone)]
struct MasterSpec {
    identity: Option<crate::DeviceKey>,
    identity_args: Vec<OsString>,
    target_id: String,
    destination: String,
    destination_fingerprint: String,
    generation: u64,
    control_socket: PathBuf,
    route_profile: Option<SshRouteProfile>,
    route: SshRoute,
}

fn add_route_options(args: &mut Vec<OsString>, route: &SshRoute, interactive: bool) {
        if let Some((address, port)) = route.proxy_endpoint() {
            args.extend([
                OsString::from("-o"),
                OsString::from("ProxyCommand=none"),
                OsString::from("-o"),
                OsString::from("ProxyJump=none"),
                OsString::from("-o"),
                OsString::from(format!("HostName={address}")),
                OsString::from("-p"),
                OsString::from(port.to_string()),
            ]);
            if let Some(alias) = route.host_key_alias() {
                args.extend([
                    OsString::from("-o"),
                    OsString::from(format!("HostKeyAlias={alias}")),
                    OsString::from("-o"),
                    OsString::from(if interactive { "StrictHostKeyChecking=ask" } else { "StrictHostKeyChecking=yes" }),
                    OsString::from("-o"),
                    OsString::from("CheckHostIP=no"),
                ]);
            }
        }
}

impl MasterSpec {
    fn master_args(&self) -> Vec<OsString> {
        let (connect_timeout, keepalive) = match self.route.kind() {
            SshRouteKind::Lan => (3, 1),
            SshRouteKind::Wan | SshRouteKind::Jump => (10, 5),
            SshRouteKind::Opaque => (30, 3),
        };
        let mut args = vec![
            "-M".into(),
            "-N".into(),
            "-S".into(),
            self.control_socket.as_os_str().to_owned(),
            "-o".into(),
            "ControlMaster=yes".into(),
            "-o".into(),
            "ControlPersist=no".into(),
            "-o".into(),
            format!("ConnectTimeout={connect_timeout}").into(),
            "-o".into(),
            format!("ServerAliveInterval={keepalive}").into(),
            "-o".into(),
            "ServerAliveCountMax=2".into(),
            "-o".into(),
            "BatchMode=yes".into(),
            // The control socket can appear before an OpenSSH login hook finishes.
            "-o".into(),
            "PermitLocalCommand=no".into(),
        ];
        args.extend_from_slice(&self.identity_args);
        add_route_options(&mut args, &self.route, false);
        args.push(self.destination.clone().into());
        args
    }

    
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshConnectionErrorCode {
    InvalidTarget,
    OwnershipConflict,
    MasterUnavailable,
    GenerationStale,
}

impl SshConnectionErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidTarget => "ssh_target_invalid",
            Self::OwnershipConflict => "ssh_runtime_ownership_conflict",
            Self::MasterUnavailable => "ssh_master_unavailable",
            Self::GenerationStale => "ssh_master_generation_stale",
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::MasterUnavailable | Self::GenerationStale)
    }
}

fn supervisor_error_is_fail_closed(code: SshConnectionErrorCode) -> bool {
    matches!(
        code,
        SshConnectionErrorCode::InvalidTarget | SshConnectionErrorCode::OwnershipConflict
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConnectionError {
    code: SshConnectionErrorCode,
    message: &'static str,
    path_errors:Vec<String>,
    setup_failure: Option<crate::SetupProbeFailure>,
    server_key_change: Option<Box<crate::SshServerKeyChange>>,
}

impl SshConnectionError {
    fn new(code: SshConnectionErrorCode, message: &'static str) -> Self {
        Self { code, message, path_errors:Vec::new(), setup_failure: None, server_key_change: None }
    }

    pub fn manual_connection_required() -> Self {
        Self::new(SshConnectionErrorCode::InvalidTarget, "Connect to this host from Settings → Remote hosts.")
    }

    #[cfg(not(unix))]
    pub fn unsupported_terminal_platform() -> Self {
        Self::new(SshConnectionErrorCode::InvalidTarget, "SSH terminal execution is unavailable on this platform.")
    }

    pub(crate) fn requires_open_ssh() -> Self {
        Self::new(SshConnectionErrorCode::InvalidTarget, "This operation requires an OpenSSH connection.")
    }

    fn setup_error(failure: crate::SetupProbeFailure) -> Self {
        let mut error = path_failure(failure.message());
        error.setup_failure = Some(failure);
        error
    }

    pub fn server_key_change(&self) -> Option<&crate::SshServerKeyChange> {
        self.server_key_change.as_deref()
    }

    pub fn setup_failure(&self) -> Option<crate::SetupProbeFailure> {
        self.setup_failure
    }

    pub fn code(&self) -> SshConnectionErrorCode {
        self.code
    }

    pub fn sanitized_message(&self) -> &'static str {
        self.message
    }
}

impl fmt::Display for SshConnectionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)?;
        for text in &self.path_errors {write!(formatter,"\n{text}")?;}
        Ok(())
    }
}

impl std::error::Error for SshConnectionError {}

#[derive(Clone)]
pub struct SshConnectionManager {
    identity: Option<crate::DeviceKey>,
    signing_claim: Option<Arc<AtomicBool>>,
    pinned_host_key: Option<Arc<str>>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    private_key_probe: bool,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fido_probe: Option<crate::FidoIdentity>,
    #[cfg(unix)]
    jump_hosts: Arc<HashMap<String, ManagedJumpHost>>,
    inner: Arc<ManagerInner>,
}

#[cfg(unix)]
pub use managed::ManagedJumpHost;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshConnectionStatus {
    Connecting,
    Connected,
    Recovering,
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshConnectionStatusChange {
    pub target_id: String,
    pub status: SshConnectionStatus,
    pub generation: Option<u64>,
    pub route: Option<SshRouteKind>,
    pub preserves_consumer_identity: bool,
}

static NEXT_TRANSPORT_OWNER_ID: AtomicU64 = AtomicU64::new(1);

struct ManagerInner {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    password_keys: password_fido::PasswordKeys,
    released_keys: StdMutex<HashSet<crate::DeviceKey>>,
    signing_gates: StdMutex<HashMap<String, Weak<Mutex<()>>>>,
    instance_id: u64,
    runtime_root: PathBuf,
    backend: Arc<dyn SshMasterBackend>,
    route_backend: Arc<dyn NetworkRouteBackend>,
    entries: StdMutex<HashMap<String, Arc<Mutex<TargetEntry>>>>,
    observed_statuses: StdMutex<HashMap<String, SshConnectionObservation>>,
    verified_leases: StdMutex<HashMap<String, SshConnectionLease>>,
    status_events: broadcast::Sender<SshConnectionStatusChange>,
    network_events: broadcast::Sender<()>,
    wan_cache: StdMutex<HashMap<(String, Vec<String>), CachedWanRoute>>,
    next_operation_id: AtomicU64,
    next_supervisor_id: AtomicU64,
    supervisors: StdMutex<HashMap<String, SupervisorRecord>>,
    stopping: AtomicBool,
    trace_started: StdInstant,
    trace_sequence: AtomicU64,
    trace_entries: StdMutex<VecDeque<RecoveryTraceEntry>>,
    latest_startup_failures: StdMutex<HashMap<String, StartupFailure>>,
    trace_flush: std::sync::mpsc::SyncSender<()>,
}

#[derive(Debug, Clone, Serialize)]
struct StartupFailure {
    stage: &'static str,
    errno: Option<i32>,
    elapsed_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
struct RecoveryTraceEntry {
    sequence: u64,
    elapsed_ms: u64,
    stage: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route: Option<SshRouteKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    child_exit_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    child_signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    master_exit: Option<process::MasterExitReport>,
}

#[derive(Serialize)]
struct RecoveryTraceFile<'a> {
    schema_version: &'static str,
    attempts: &'a VecDeque<RecoveryTraceEntry>,
    latest_startup_failures: &'a HashMap<String, StartupFailure>,
}

struct SupervisorRecord {
    id: u64,
    fingerprint: String,
    managed: bool,
    task: JoinHandle<()>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SshConnectionObservation {
    status: SshConnectionStatus,
    generation: Option<u64>,
    route: Option<SshRouteKind>,
}

#[derive(Debug, Clone)]
struct CachedWanRoute {
    addresses: Vec<Ipv4Addr>,
    expires_at: StdInstant,
}

impl Drop for ManagerInner {
    fn drop(&mut self) {
        let supervisors = self
            .supervisors
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for supervisor in supervisors.values() {
            supervisor.task.abort();
        }
        supervisors.clear();
        let entries = self
            .entries
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (target_id, entry) in entries.iter() {
            if let Ok(mut entry) = entry.try_lock() {
                let previous = std::mem::replace(&mut entry.state, ConnectionState::Dormant);
                drop(previous);
                let target_dir = target_runtime_directory(&self.runtime_root, target_id);
                cleanup_receipt(&target_dir.join(RECEIPT_NAME));
                let _ = fs::remove_dir(target_dir);
            }
        }
        let _ = fs::remove_dir(&self.runtime_root);
        if let Some(parent) = self.runtime_root.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}

struct TargetEntry {
    instance_id: u64,
    retired: bool,
    path_errors:Vec<String>,
    next_generation: u64,
    state: ConnectionState,
    lan_upgrade_suppressed_until: Option<Instant>,
    candidate_gate: Arc<Mutex<()>>,
    network: Option<LocalNetworkSnapshot>,
    network_revision: u64,
}

enum ConnectionState {
    Dormant,
    Online(Box<OnlineConnection>),
    Recovering { attempt: usize, next_retry: Instant },
}

struct OnlineConnection {
    connection_id: u64,
    rank: usize,
    spec: ConnectionSpec,
    transport: OnlineTransport,
    retry_attempt: usize,
    connected_at: Instant,
}

struct ConnectionSpec {
    target_id: String,
    destination: String,
    destination_fingerprint: String,
    generation: u64,
    route_profile: Option<SshRouteProfile>,
    route: SshRoute,
}

struct OpenSshConnection {
    identity: Option<crate::DeviceKey>,
    socket_generation: u64,
    control_socket: PathBuf,
    master: Box<dyn OwnedMaster>,
}

enum OnlineTransport {
    OpenSsh(OpenSshConnection),
    #[cfg(unix)]
    Managed(Arc<crate::ManagedSshConnection>),
}

enum VerifiedTransport {
    OpenSsh(crate::SshEndpoint),
    #[cfg(unix)]
    Managed(Arc<crate::ManagedSshConnection>),
}

impl OnlineTransport {
    fn verify(&mut self) -> io::Result<()> {
        match self {
            Self::OpenSsh(open_ssh) => {
                if !open_ssh.master.is_alive()? {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                verify_control_socket(&open_ssh.control_socket)
            }
            #[cfg(unix)]
            Self::Managed(connection) => if connection.is_closed() {
                Err(io::ErrorKind::ConnectionAborted.into())
            } else {
                Ok(())
            },
        }
    }
}

impl Drop for OnlineTransport {
    fn drop(&mut self) {
        match self {
            Self::OpenSsh(open_ssh) => cleanup_control_socket(&open_ssh.control_socket),
            #[cfg(unix)]
            Self::Managed(connection) => {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let connection = connection.clone();
                    runtime.spawn(async move {
                        let _ = tokio::time::timeout(CHECK_TIMEOUT, connection.disconnect()).await;
                    });
                }
            }
        }
    }
}

impl OnlineConnection {
    fn verified_transport(&self) -> VerifiedTransport {
        match &self.transport {
            OnlineTransport::OpenSsh(open_ssh) => VerifiedTransport::OpenSsh(crate::SshEndpoint {
                destination: self.spec.destination.clone(),
                control_socket: open_ssh.control_socket.to_string_lossy().into_owned(),
            }),
            #[cfg(unix)]
            OnlineTransport::Managed(connection) => VerifiedTransport::Managed(connection.clone()),
        }
    }

    fn failed_state(&self) -> ConnectionState {
        let prior = if self.connected_at.elapsed() >= STABLE_CONNECTION_RESET {
            0
        } else {
            self.retry_attempt
        };
        let attempt = prior.saturating_add(1).min(RETRY_DELAYS.len() + 1);
        // Preserve immediate recovery for a single failure, but not a chain of
        // successful handshakes that never become stable connections.
        let delay = if prior == 0 {
            Duration::ZERO
        } else {
            retry_delay(prior)
        };
        tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_retry_scheduled",
            target_id=self.spec.target_id.as_str(), generation=self.spec.generation,
            attempt, retry_delay_ms=delay.as_millis() as u64);
        ConnectionState::Recovering {
            attempt,
            next_retry: Instant::now() + delay,
        }
    }
}

/// Keeps the superseded master alive long enough for generation consumers to
/// replace their child channel, while still guaranteeing cleanup if the
/// retirement task is cancelled during Host shutdown.
fn retire_after_grace(online: OnlineConnection) {
    let retire_at = Instant::now() + OLD_ROUTE_RETIRE_GRACE;
    tokio::spawn(async move {
        tokio::time::sleep_until(retire_at).await;
        drop(online);
    });
}

#[derive(Debug, Serialize)]
struct OwnershipReceipt<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    identity: Option<&'a crate::DeviceKey>,
    #[serde(skip_serializing_if = "Option::is_none")]
    socket_generation: Option<u64>,
    target_id: &'a str,
    generation: u64,
    master_pid: u32,
    destination: &'a str,
    destination_fingerprint: &'a str,
    control_socket: &'a Path,
    route: SshRouteKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_profile: Option<&'a SshRouteProfile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OwnedReceipt {
    #[serde(default)]
    identity: Option<crate::DeviceKey>,
    #[serde(default)]
    socket_generation: Option<u64>,
    target_id: String,
    generation: u64,
    master_pid: u32,
    destination: String,
    destination_fingerprint: String,
    control_socket: PathBuf,
    route: SshRouteKind,
    #[serde(default)]
    route_profile: Option<SshRouteProfile>,
}

impl SshConnectionManager {
    // One claim per address race. Only a verified route may claim it. A failed
    // signature must not cause another candidate to prompt again.
    fn for_route_race(&self) -> Self {
        let mut scoped = self.clone();
        scoped.signing_claim = self.identity.as_ref().filter(|key| key.source.requires_station_ssh())
            .map(|_| Arc::new(AtomicBool::new(false)));
        scoped
    }

    fn claim_signature(&self) -> Result<(), SshConnectionError> {
        if self.signing_claim.as_ref().is_some_and(|claimed| claimed.swap(true, Ordering::AcqRel)) {
            return Err(path_failure("Another verified route was selected."));
        }
        Ok(())
    }

    pub fn with_identity(&self, identity: Option<&crate::DeviceKey>) -> Self {
        Self {
            identity: identity.cloned(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            private_key_probe: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            fido_probe: None,
            signing_claim: None,
            ..self.clone()
        }
    }

    /// Admission allows an attempt. The agent still authorizes each signature.
    pub fn waiting_for_key(&self, key: &crate::DeviceKey) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.private_key_probe && self.fido_probe.as_ref().is_some_and(|f|f.identity()==*key) {return false;}
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(waiting) = self.inner.password_keys.waiting(key) {
            return waiting;
        }
        #[cfg(target_os = "macos")]
        if key.source.requires_station_ssh() {
            return key.wait_for_unlock && !crate::hardware_key::macos_private::is_unlocked(key);
        }
        key.wait_for_unlock && !self.inner.released_keys.lock().expect("SSH key admission").contains(key)
    }

    pub fn release_key(&self, key: &crate::DeviceKey) {
        if key.source.requires_station_ssh() {
            return;
        }
        if key.wait_for_unlock {
            self.inner.released_keys.lock().expect("SSH key admission").insert(key.clone());
        }
    }

    pub async fn unlock_private_key(&self, key: &crate::DeviceKey) -> io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            let _signing = self.lock_signer(key).await;
            crate::hardware_key::macos_private::unlock(key.clone()).await
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = key;
            Err(io::Error::other("Station's private signing service is unavailable"))
        }
    }

    fn require_key_release(&self) -> Result<(), SshConnectionError> {
        if self.identity.as_ref().is_some_and(|key| self.waiting_for_key(key)) {
            return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget, "Waiting for SSH key unlock in Settings → Hosts."));
        }
        Ok(())
    }

    async fn signing_slot(&self, route: &SshRoute) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, SshConnectionError> {
        let Some(key) = &self.identity else { return Ok(None) };
        if !key.wait_for_unlock { return Ok(None); }
        if let Some((address,port)) = route.proxy_endpoint() {
            tokio::time::timeout(Duration::from_secs(3), tokio::net::TcpStream::connect((address.as_str(),port))).await
                .map_err(|_| path_failure("SSH address timed out."))?.map_err(|_| path_failure("SSH address is unreachable."))?;
        }
        Ok(Some(self.lock_signer(key).await))
    }

    async fn lock_signer(&self, key: &crate::DeviceKey) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut gates = self.inner.signing_gates.lock().expect("SSH signing gates lock");
            gates.retain(|_, slot| slot.strong_count() > 0);
            if let Some(gate) = gates.get(&key.fingerprint).and_then(Weak::upgrade) { gate } else {
                let gate = Arc::new(Mutex::new(()));
                gates.insert(key.fingerprint.clone(), Arc::downgrade(&gate));
                gate
            }
        };
        gate.lock_owned().await
    }

    async fn identity_options(&self, destination: &str, route: &[OsString]) -> Result<Option<crate::identity::agent::IdentityOptions>, SshConnectionError> {
        let Some(key) = &self.identity else { return Ok(None) };
        crate::identity::agent::options(destination, route, key).await.map(Some)
            .map_err(|error| SshConnectionError::new(SshConnectionErrorCode::InvalidTarget, crate::identity::agent::reason(&error)))
    }

    pub fn system(runtime_root: PathBuf) -> Self {
        let manager = Self::with_backends(
            runtime_root,
            Arc::new(OpenSshBackend::system()),
            Arc::new(SystemNetworkRouteBackend),
        );
        spawn_platform_network_monitor(Arc::downgrade(&manager.inner));
        manager
    }

    

    fn with_backends(
        runtime_root: PathBuf,
        backend: Arc<dyn SshMasterBackend>,
        route_backend: Arc<dyn NetworkRouteBackend>,
    ) -> Self {
        let (status_events, _) = broadcast::channel(64);
        let (network_events, _) = broadcast::channel(16);
        let (trace_flush, flush_requests) = std::sync::mpsc::sync_channel(1);
        let manager = Self {
            identity: None,
            pinned_host_key: None,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            private_key_probe: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            fido_probe: None,
            signing_claim: None,
            #[cfg(unix)]
            jump_hosts: Arc::default(),
            inner: Arc::new(ManagerInner {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                password_keys: Default::default(),
                released_keys: StdMutex::default(),
                signing_gates: StdMutex::new(HashMap::new()),
                instance_id: NEXT_TRANSPORT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
                runtime_root,
                backend,
                route_backend,
                entries: StdMutex::new(HashMap::new()),
                observed_statuses: StdMutex::new(HashMap::new()),
                verified_leases: StdMutex::new(HashMap::new()),
                status_events,
                network_events,
                wan_cache: StdMutex::new(HashMap::new()),
                next_operation_id: AtomicU64::new(1),
                next_supervisor_id: AtomicU64::new(1),
                supervisors: StdMutex::new(HashMap::new()),
                stopping: AtomicBool::new(false),
                trace_flush,
                trace_started: StdInstant::now(),
                trace_sequence: AtomicU64::new(1),
                trace_entries: StdMutex::new(VecDeque::with_capacity(RECOVERY_TRACE_CAPACITY)),
                latest_startup_failures: StdMutex::new(HashMap::new()),
            }),
        };
        let weak = Arc::downgrade(&manager.inner);
        // One writer per manager, no unbounded tasks or queue, and no strong
        // reference keeping a retired manager alive while waiting for work.
        let _ = std::thread::Builder::new()
            .name("station-recovery-trace".into())
            .spawn(move || {
                while flush_requests.recv().is_ok() {
                    std::thread::sleep(Duration::from_millis(100));
                    while flush_requests.try_recv().is_ok() {}
                    let Some(inner) = weak.upgrade() else {
                        break;
                    };
                    flush_recovery_trace(&inner);
                }
            });
        manager
    }

    /// Ensure exactly one Rust-owned liveness supervisor is running for a
    /// required SSH target. The supervisor owns retry timing and observes the
    /// verified master generation; native adapters only consume its events.
    pub fn ensure_supervisor(
        &self,
        target_id: &str,
        destination: &str,
    ) -> Result<(), SshConnectionError> {
        self.ensure_supervisor_internal(target_id, destination, None)
    }

    pub fn ensure_supervisor_routed(
        &self,
        target_id: &str,
        destination: &str,
        profile: SshRouteProfile,
    ) -> Result<(), SshConnectionError> {
        if !profile.validate() {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the configured SSH route profile is invalid",
            ));
        }
        self.ensure_supervisor_internal(target_id, destination, Some(profile))
    }

    fn ensure_supervisor_internal(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<SshRouteProfile>,
    ) -> Result<(), SshConnectionError> {
        validate_target(target_id, destination)?;
        self.validate_managed_config(destination, profile.as_ref())?;
        self.require_key_release()?;
        let fingerprint = self.connection_fingerprint(destination, profile.as_ref());
        self.record_initial_status(target_id);
        let mut supervisors = self
            .inner
            .supervisors
            .lock()
            .expect("SSH supervisor map poisoned");
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(master_unavailable());
        }
        if let Some(current) = supervisors.get(target_id) {
            if (current.managed || self.pinned_host_key.is_some()) && current.fingerprint != fingerprint {
                return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                    "Retire the previous SSH connection before changing its verified configuration."));
            }
            return Ok(());
        }
        let supervisor_id = self
            .inner
            .next_supervisor_id
            .fetch_add(1, Ordering::Relaxed);
        let manager = self.clone();
        let owned_target_id = target_id.to_owned();
        let owned_destination = destination.to_owned();
        let task = tokio::spawn(async move {
            loop {
                let result = std::panic::AssertUnwindSafe(manager.run_supervisor_guard(
                    &owned_target_id,
                    &owned_destination,
                    profile.as_ref(),
                ))
                .catch_unwind()
                .await;
                if result.is_ok() {
                    manager.clear_supervisor(&owned_target_id, supervisor_id);
                    break;
                }
                tracing::error!(
                    execution_target_id = %owned_target_id,
                    "SSH supervisor panicked; rearming target demand"
                );
                tokio::time::sleep(SUPERVISOR_REARM_DELAY).await;
            }
        });
        supervisors.insert(
            target_id.to_owned(),
            SupervisorRecord {
                id: supervisor_id,
                fingerprint,
                managed: self.pinned_host_key.is_some(),
                task,
            },
        );
        Ok(())
    }

    async fn run_supervisor_guard(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) {
        loop {
            let terminal_error = self.run_supervisor(target_id, destination, profile).await;
            let Some(error) = terminal_error else {
                tracing::error!(
                    execution_target_id = %target_id,
                    "SSH supervisor loop ended without a terminal error; rearming demand"
                );
                tokio::time::sleep(SUPERVISOR_REARM_DELAY).await;
                continue;
            };

            if supervisor_error_is_fail_closed(error.code()) {
                tracing::warn!(
                    execution_target_id = %target_id,
                    %error,
                    "SSH supervisor stopped with a fail-closed target error"
                );
                return;
            }

            tracing::warn!(
                execution_target_id = %target_id,
                %error,
                "SSH supervisor loop ended; rearming target demand"
            );
            tokio::time::sleep(SUPERVISOR_REARM_DELAY).await;
        }
    }

    async fn run_supervisor(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Option<SshConnectionError> {
        let mut network_events = self.inner.network_events.subscribe();
        let mut route_audit = tokio::time::interval(ROUTE_AUDIT_INTERVAL);
        route_audit.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        route_audit.tick().await;
        self.refresh_network_state(target_id, false).await;
        loop {
            let mut round = match self
                .recover_until_connected_internal(target_id, destination, profile)
                .await
            {
                Ok(lease) => lease,
                Err(error) if error.code().retryable() => continue,
                Err(error) => return Some(error),
            };
            let mut lease = round.lease.clone();
            let mut exited = lease.exited.clone();
            let stable_deadline = Instant::now() + STABLE_CONNECTION_RESET;
            let mut stable = false;
            loop {
                let network_wake = tokio::select! {
                    ready = async { first_ready(round.pending.as_mut().expect("pending master race")).await }, if round.pending.is_some() => {
                        let Ok((rank, online)) = ready else {round.pending = None; continue};
                        let lan_address = lan_endpoint(&online);
                        match self.promote(&lease, round.network_revision, online, rank).await {
                            Ok(next) => {
                                round.pending.as_mut().unwrap().accept(&rank);
                                round.rank = rank;
                                round.lan_address = lan_address;
                                exited = next.exited.clone();
                                lease = next;
                            }
                            Err(error) if error.code() == SshConnectionErrorCode::GenerationStale => break,
                            Err(_) => continue,
                        }
                        continue;
                    }
                    _ = wait_for_master_exit(&mut exited) => {
                        self.record_master_exit(target_id, lease.generation).await;
                        let _ = self.retire_route_generation(&lease, lease.route() == SshRouteKind::Lan, true).await;
                        break;
                    },
                    _ = tokio::time::sleep_until(stable_deadline), if !stable => {
                        stable = true;
                        self.reset_retry_state(target_id).await;
                        continue;
                    },
                    _ = route_audit.tick(), if profile.is_some() => {
                        self.record_terminal_route_stage("route_audit", target_id, lease.generation);
                        false
                    },
                    event = network_events.recv() => {
                        if matches!(event, Err(broadcast::error::RecvError::Closed)) { return None; }
                        true
                    },
                };
                let Some(profile) = profile else {
                    continue;
                };
                let changed = self.refresh_network_state(target_id, network_wake).await;
                if network_wake {
                    self.record_terminal_route_stage(
                        "network_reconciled",
                        target_id,
                        lease.generation,
                    );
                }
                if let Some(address) = round.lan_address {
                    if !self.inner.route_backend.lan_is_direct(address).unwrap_or(false) {
                        let _ = self.retire_route_generation(&lease, true, false).await;
                        break;
                    }
                }
                if !changed && round.pending.is_some() {
                    continue;
                }
                let (revision, lan_allowed) = {
                    let entry = self.entry(target_id);
                    let entry = entry.lock().await;
                    (entry.network_revision, entry.lan_upgrade_suppressed_until.is_none_or(|until| until <= Instant::now()))
                };
                round.network_revision = revision;
                round.pending = if profile.selection() == RouteSelection::PreferRank && round.rank > 0 {
                    let directory = match self.connection_target_directory(target_id) {
                        Ok(directory) => directory,
                        Err(error) => return Some(error),
                    };
                    Some(self.master_race(target_id, destination, Some(profile), lease.generation.saturating_add(1),
                        directory, RouteScope {lan_allowed, limit: round.rank}))
                } else {
                    None
                };

            }
        }
    }

    async fn refresh_network_state(&self, target_id: &str, force: bool) -> bool {
        let Ok(network) = self.inner.route_backend.local_network() else {
            return false;
        };
        let entry = self.entry(target_id);
        let mut entry = entry.lock().await;
        if !force && entry.network.as_ref() == Some(&network) {
            return false;
        }
        let initialized = entry.network.is_some();
        entry.network = Some(network);
        if initialized || force {
            entry.network_revision = entry.network_revision.saturating_add(1);
            entry.lan_upgrade_suppressed_until = None;
        }
        if initialized {
            if let ConnectionState::Recovering {
                attempt,
                next_retry,
            } = &mut entry.state
            {
                *attempt = 0;
                *next_retry = Instant::now();
            }
        }
        true
    }

    fn record_terminal_route_stage(&self, stage: &'static str, target: &str, generation: u64) {
        tracing::info!(target: "polar_station_operation", component = "SSH", event = stage, target_id = target, generation);
        record_recovery_trace(&self.inner, stage, None, Some(generation), None);
    }

    async fn record_master_exit(&self, target: &str, generation: u64) {
        let entry = self.entry(target);
        let entry = entry.lock().await;
        let report = match &entry.state {
            ConnectionState::Online(online) if online.spec.generation == generation => {
                match &online.transport {
                    OnlineTransport::OpenSsh(open_ssh) => open_ssh.master.exit_report(),
                    #[cfg(unix)]
                    OnlineTransport::Managed(_) => None,
                }
            }
            _ => None,
        };
        tracing::info!(target: "polar_station_operation", component="SSH", event="master_exit", target_id=target, generation);
        append_recovery_trace(
            &self.inner,
            RecoveryTraceEntry {
                sequence: self.inner.trace_sequence.fetch_add(1, Ordering::Relaxed),
                elapsed_ms: self
                    .inner
                    .trace_started
                    .elapsed()
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX),
                stage: "master_exit",
                status: None,
                generation: Some(generation),
                route: None,
                child_exit_code: report.as_ref().and_then(|r| r.code),
                child_signal: report
                    .as_ref()
                    .and_then(|r| r.signal)
                    .map(|s| s.to_string()),
                target_id: Some(target.to_owned()),
                master_exit: report,
            },
        );
    }

    fn clear_supervisor(&self, target_id: &str, supervisor_id: u64) {
        let mut supervisors = self
            .inner
            .supervisors
            .lock()
            .expect("SSH supervisor map poisoned");
        if supervisors
            .get(target_id)
            .is_some_and(|record| record.id == supervisor_id)
        {
            supervisors.remove(target_id);
        }
    }

    async fn reset_retry_state(&self, target_id: &str) {
        let Some(entry) = self
            .inner
            .entries
            .lock()
            .expect("SSH manager entry map poisoned")
            .get(target_id)
            .cloned()
        else {
            return;
        };
        let mut entry = entry.lock().await;
        if let ConnectionState::Online(online) = &mut entry.state {
            if online.connected_at.elapsed() >= STABLE_CONNECTION_RESET {
                online.retry_attempt = 0;
            }
        }
    }

    pub async fn wait_for_connected_after(
        &self,
        target_id: &str,
        destination: &str,
        after: Option<SshTransportGenerationV1>,
    ) -> Result<SshTransportGenerationV1, SshConnectionError> {
        self.wait_for_connected_after_internal(target_id, destination, None, after)
            .await
    }

    pub async fn wait_for_connected_after_routed(
        &self,
        target_id: &str,
        destination: &str,
        profile: &SshRouteProfile,
        after: Option<SshTransportGenerationV1>,
    ) -> Result<SshTransportGenerationV1, SshConnectionError> {
        if !profile.validate() {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the configured SSH route profile is invalid",
            ));
        }
        self.wait_for_connected_after_internal(target_id, destination, Some(profile), after)
            .await
    }

    async fn wait_for_connected_after_internal(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        after: Option<SshTransportGenerationV1>,
    ) -> Result<SshTransportGenerationV1, SshConnectionError> {
        validate_target(target_id, destination)?;
        let mut changes = self.subscribe_status_changes();
        self.ensure_supervisor_internal(target_id, destination, profile.cloned())?;
        loop {
            // OpenSSH status subscribers may observe routes installed by a routed
            // owner. A managed requester must see the exact pinned configuration.
            let current = if self.pinned_host_key.is_some() {
                self.lease_if_connected(target_id, destination, profile).await.ok()
                    .map(|lease| lease.transport_generation())
            } else {
                self.transport_generation(target_id).await
            };
            if let Some(current) = current.filter(|current| transport_generation_is_after(current, after.as_ref())) {
                return Ok(current);
            }
            match changes.recv().await {
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(master_unavailable());
                }
            }
        }
    }

    pub async fn transport_generation(
        &self,
        target_id: &str,
    ) -> Option<SshTransportGenerationV1> {
        self.inner
            .verified_leases
            .lock()
            .expect("SSH verified lease map poisoned")
            .get(target_id)
            .map(SshConnectionLease::transport_generation)
    }

    pub fn transport_generation_for_lease(
        &self,
        lease: &SshConnectionLease,
    ) -> SshTransportGenerationV1 {
        lease.transport_generation()
    }

    pub async fn acquire(
        &self,
        target_id: &str,
        destination: &str,
    ) -> Result<SshConnectionLease, SshConnectionError> {
        self.acquire_internal(target_id, destination, None).await.map(|round|round.lease)
    }

    pub async fn acquire_routed(
        &self,
        target_id: &str,
        destination: &str,
        profile: &SshRouteProfile,
    ) -> Result<SshConnectionLease, SshConnectionError> {
        if !profile.validate() {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the configured SSH route profile is invalid",
            ));
        }
        if self.pinned_host_key.is_some() || profile.selection() == RouteSelection::PreferRank {
            // The supervisor keeps higher-ranked attempts alive after this consumer returns.
            #[cfg(not(unix))]
            let extra = Duration::ZERO;
            #[cfg(unix)]
            let extra = if self.pinned_host_key.is_some() {
                self.identity.as_ref().map(|k| k.source.signing_allowance()).unwrap_or_default()
                    + profile.addresses().iter().filter_map(|route| route.jump_host_id.as_deref())
                        .map(|id| self.jump_budget(id)).max().unwrap_or_default()
            } else { Duration::ZERO };
            tokio::time::timeout(
                STARTUP_TIMEOUT + extra,
                self.wait_for_connected_after_routed(target_id, destination, profile, None),
            )
            .await
            .map_err(|_| {
                path_failure("No SSH address was ready before the connection deadline.")
            })??;
            return self
                .lease_if_connected(target_id, destination, Some(profile))
                .await;
        }
        self.acquire_internal(target_id, destination, Some(profile))
            .await
            .map(|round| round.lease)
    }

    pub async fn lease_if_connected(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<SshConnectionLease, SshConnectionError> {
        validate_target(target_id, destination)?;
        if profile.is_some_and(|profile| !profile.validate()) {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the configured SSH route profile is invalid",
            ));
        }
        self.validate_managed_config(destination, profile)?;
        let expected_fingerprint = self.connection_fingerprint(destination, profile);
        let mut lease = self
            .inner
            .verified_leases
            .lock()
            .expect("SSH verified lease map poisoned")
            .get(target_id)
            .cloned()
            .ok_or_else(master_unavailable)?;
        if lease.destination_fingerprint != expected_fingerprint || lease.master_exited() {
            return Err(master_unavailable());
        }
        lease.operation_id = self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed);
        Ok(lease)
    }

    async fn acquire_internal(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<ConnectedRound, SshConnectionError> {
        validate_target(target_id, destination)?;
        self.validate_managed_config(destination, profile)?;
        if self.inner.stopping.load(Ordering::Acquire) {
            return Err(master_unavailable());
        }
        let entry = self.entry(target_id);
        self.refresh_network_state(target_id, false).await;
        let fingerprint = self.connection_fingerprint(destination, profile);
        // Serialize candidate ownership, never the published state or healthy lease reads.
        let gate = entry.lock().await.candidate_gate.clone();
        let wait = tracing::info_span!(target: "polar_station_operation", "ssh_candidate_gate_wait", component="SSH", target_id);
        let _candidate = tracing::Instrument::instrument(gate.lock(), wait).await;
        let (generation, network_revision, previous_attempt, lan_allowed, target_dir) = {
            let mut entry = entry.lock().await;
            if entry.retired || self.inner.stopping.load(Ordering::Acquire) {
                return Err(master_unavailable());
            }
            self.record_initial_status(target_id);
            let instance_id = entry.instance_id;
            if let ConnectionState::Online(online) = &mut entry.state {
                if online.spec.destination_fingerprint != fingerprint
                    && (self.pinned_host_key.is_some() || !matches!(online.transport, OnlineTransport::OpenSsh(_)))
                {
                    return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                        "Retire the previous SSH connection before changing its verified configuration."));
                }
                if online.spec.destination_fingerprint == fingerprint
                    && online.transport.verify().is_ok()
                {
                    return Ok(ConnectedRound {
                        lease: self.lease(online, instance_id),
                        rank: online.rank,
                        lan_address: lan_endpoint(online),
                        network_revision: entry.network_revision,
                        pending: None,
                    });
                }
                entry.state = online.failed_state();
                self.record_status(target_id, SshConnectionStatus::Recovering);
            }
            let previous_attempt = match entry.state {
                ConnectionState::Recovering {
                    attempt,
                    next_retry,
                } => {
                    if Instant::now() < next_retry {
                        return Err(master_unavailable());
                    }
                    attempt
                }
                _ => 0,
            };
            let state = (
                entry.next_generation.saturating_add(1),
                entry.network_revision,
                previous_attempt,
                entry
                    .lan_upgrade_suppressed_until
                    .is_none_or(|deadline| deadline <= Instant::now()),
                self.connection_target_directory(target_id)?,
            );
            entry.state = ConnectionState::Recovering {
                attempt: previous_attempt,
                next_retry: Instant::now(),
            };
            state
        };
        let span = tracing::info_span!(target: "polar_station_operation", "ssh_connect", component = "SSH", target_id, generation, network_revision, outcome = "cancelled");
        let mut race = self.master_race(
            target_id,
            destination,
            profile,
            generation,
            target_dir.clone(),
            RouteScope {
                lan_allowed,
                limit: usize::MAX,
            },
        );
        let (mut entry, candidate) = loop {
            let ready = tracing::Instrument::instrument(first_ready(&mut race), span.clone()).await;
            let mut candidate = match ready {
                Ok((rank, online)) => prepare_candidate_receipt(Ok(online), &target_dir)
                    .await
                    .map(|(online, receipt)| (rank, online, receipt)),
                Err(error) => Err(error),
            };
            let guard = entry.lock().await;
            if guard.retired || guard.network_revision != network_revision
                || self.inner.stopping.load(Ordering::Acquire)
            {
                span.record("outcome", "stale");
                return Err(master_unavailable());
            }
            if let Ok((_, online, _)) = &mut candidate {
                if online.transport.verify().is_err() {
                    if race.is_empty() {
                        break (guard, Err(master_unavailable()));
                    }
                    continue;
                }
            }
            break (guard, candidate);
        };
        let (rank, mut online, receipt) = match candidate {
            Ok(candidate) => candidate,
            Err(error) => {
                entry.path_errors.clone_from(&error.path_errors);
                let attempt = previous_attempt.saturating_add(1).min(RETRY_DELAYS.len());
                entry.state = ConnectionState::Recovering {
                    attempt,
                    next_retry: Instant::now() + retry_delay(attempt),
                };
                self.record_status(target_id, recovery_status(attempt));
                span.record("outcome", "failed");
                return Err(error);
            }
        };
        if let Err(error) = receipt.map_or(Ok(()), PreparedReceipt::publish) {
            entry.state = ConnectionState::Recovering {
                attempt: previous_attempt.saturating_add(1),
                next_retry: Instant::now() + retry_delay(previous_attempt.saturating_add(1)),
            };
            span.record("outcome", "failed");
            return Err(error);
        }
        let lease = self.lease(&online, entry.instance_id);
        online.retry_attempt = previous_attempt;
        online.connected_at = Instant::now();
        entry.next_generation = generation;
        entry.path_errors.clear();
        let lan_address = lan_endpoint(&online);
        online.rank = rank;
        entry.state = ConnectionState::Online(Box::new(online));
        race.accept(&rank);
        self.record_connected_lease(&lease, false);
        span.record("outcome", "ok");
        Ok(ConnectedRound {
            lease,
            rank,
            lan_address,
            network_revision,
            pending: (!race.is_empty()).then_some(race),
        })
    }

    

    async fn recover_until_connected_internal(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<ConnectedRound, SshConnectionError> {
        let mut network_events = self.inner.network_events.subscribe();
        loop {
            let attempt = self.acquire_internal(target_id, destination, profile);
            tokio::pin!(attempt);
            let result = loop {
                tokio::select! {
                    result = &mut attempt => break Some(result),
                    event = network_events.recv() => {
                        if event.is_err() || self.refresh_network_state(target_id, true).await { break None; }
                    },
                }
            };
            match result {
                Some(Ok(lease)) => return Ok(lease),
                Some(Err(error)) if !error.code().retryable() => return Err(error),
                None => continue,
                Some(Err(_)) => {}
            }
            let deadline = self
                .retry_deadline(target_id)
                .await
                .unwrap_or_else(Instant::now);
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline) => break,
                    event = network_events.recv() => {
                        if event.is_err() || self.refresh_network_state(target_id, true).await { break; }
                    },
                }
            }
        }
    }

    pub fn subscribe_status_changes(
        &self,
    ) -> broadcast::Receiver<SshConnectionStatusChange> {
        self.inner.status_events.subscribe()
    }

    pub async fn address_status(&self, id: &str, generation: Option<u64>) -> (Option<usize>, Vec<String>) {
        let entry = self
            .inner
            .entries
            .lock()
            .expect("SSH entry map poisoned")
            .get(id)
            .cloned();
        let Some(entry) = entry else {
            return (None, Vec::new());
        };
        let entry = entry.lock().await;
        let rank = match &entry.state {
            ConnectionState::Online(online)
                if Some(online.spec.generation) == generation && online.spec.route_profile.is_some() =>
            {
                Some(online.rank)
            }
            _ => None,
        };
        (rank, entry.path_errors.clone())
    }

    /// Socket address used by this generation, when routed explicitly by Station.
    pub fn observed_endpoint(&self, id: &str, generation: u64) -> Option<String> {
        self.observed_connection(id, generation)?.0
    }

    /// Address and algorithms come from the same current, authenticated lease.
    pub fn observed_connection(&self, id: &str, generation: u64) -> Option<(Option<String>, NegotiatedSshAlgorithms)> {
        let leases = self.inner.verified_leases.lock().expect("SSH verified lease map poisoned");
        let lease = leases.get(id)?;
        (lease.generation == generation && !lease.master_exited()).then(|| {
            (lease.network_endpoint.clone(), lease.negotiated_algorithms.borrow().clone())
        })
    }

    /// Security summary scoped to the verified connection used by the operation.
    #[cfg(unix)]
    pub async fn key_exchange_summary(&self, lease: &SshConnectionLease) -> Result<String, SshConnectionError> {
        self.validate(lease).await?;
        Ok(process::key_exchange_summary(lease.negotiated_algorithms.borrow().key_exchange.as_deref()))
    }

    pub fn current_status_change(
        &self,
        target_id: &str,
    ) -> Option<SshConnectionStatusChange> {
        let observation = *self
            .inner
            .observed_statuses
            .lock()
            .expect("SSH manager status map poisoned")
            .get(target_id)?;
        Some(SshConnectionStatusChange {
            target_id: target_id.to_owned(),
            status: observation.status,
            generation: observation.generation,
            route: observation.route,
            preserves_consumer_identity: true,
        })
    }

    pub fn record_terminal_exit(&self, code: Option<u32>, signal: Option<String>) {
        append_recovery_trace(
            &self.inner,
            RecoveryTraceEntry {
                sequence: self.inner.trace_sequence.fetch_add(1, Ordering::Relaxed),
                elapsed_ms: self
                    .inner
                    .trace_started
                    .elapsed()
                    .as_millis()
                    .try_into()
                    .unwrap_or(u64::MAX),
                stage: "pane_child_exited_recheck_session",
                status: None,
                generation: None,
                route: None,
                child_exit_code: code,
                child_signal: signal,
                target_id: None,
                master_exit: None,
            },
        );
    }

    pub fn record_consumer_recovery_stage(&self, stage: &'static str) {
        record_recovery_trace(&self.inner, stage, None, None, None);
    }

    pub async fn validate(
        &self,
        lease: &SshConnectionLease,
    ) -> Result<(), SshConnectionError> {
        self.verified_transport(lease).await.map(|_| ())
    }

    async fn verified_transport(
        &self,
        lease: &SshConnectionLease,
    ) -> Result<VerifiedTransport, SshConnectionError> {
        if lease.manager_instance_id != self.inner.instance_id {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "The SSH lease belongs to another connection manager.",
            ));
        }
        let entry = {
            self.inner
                .entries
                .lock()
                .expect("SSH manager entry map poisoned")
                .get(&lease.target_id)
                .cloned()
        }
        .ok_or_else(|| {
            SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the SSH master lease is no longer registered",
            )
        })?;
        let mut entry = entry.lock().await;
        let previous = std::mem::replace(&mut entry.state, ConnectionState::Dormant);
        let ConnectionState::Online(mut online) = previous else {
            entry.state = previous;
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the SSH master lease generation is stale",
            ));
        };
        if !self.owns_lease(&online, lease) {
            entry.state = ConnectionState::Online(online);
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the requested SSH master lease is stale; the current generation remains healthy",
            ));
        }
        if online.transport.verify().is_err() {
            entry.state = online.failed_state();
            self.record_status(&lease.target_id, SshConnectionStatus::Recovering);
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::MasterUnavailable,
                "the shared SSH master is unavailable; retry the operation",
            ));
        }
        let current_lease = self.lease(&online, entry.instance_id);
        let transport = online.verified_transport();
        entry.state = ConnectionState::Online(online);
        self.record_connected_lease(&current_lease, false);
        Ok(transport)
    }

    /// Run one host-generated command on the currently published connection.
    #[cfg(unix)]
    pub async fn exec(
        &self,
        lease: &SshConnectionLease,
        command: &str,
        timeout: Duration,
        output_limit: usize,
    ) -> io::Result<crate::SshCommandOutput> {
        self.exec_with_input(lease, command, &[], timeout, output_limit).await
    }

    /// Write binary stdin, then drain stdout and stderr until the remote exit.
    #[cfg(unix)]
    pub async fn exec_with_input(
        &self,
        lease: &SshConnectionLease,
        command: &str,
        input: &[u8],
        timeout: Duration,
        output_limit: usize,
    ) -> io::Result<crate::SshCommandOutput> {
        tokio::time::timeout(timeout, async {
            match self.verified_transport(lease).await.map_err(io::Error::other)? {
                VerifiedTransport::OpenSsh(endpoint) => {
                    crate::exec::on_master(endpoint, command.to_owned(), output_limit, input).await
                }
                VerifiedTransport::Managed(connection) => connection.exec(command, output_limit, input).await,
            }
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "SSH command timed out"))?
    }

    /// Open an interactive terminal on the currently published lease.
    #[cfg(unix)]
    pub async fn open_terminal(
        &self,
        lease: &SshConnectionLease,
        command: &str,
        term: &str,
        size: crate::SshTerminalSize,
    ) -> io::Result<crate::SshTerminal> {
        match self.verified_transport(lease).await.map_err(io::Error::other)? {
            VerifiedTransport::Managed(connection) => connection.open_terminal(command, term, size).await,
            VerifiedTransport::OpenSsh(endpoint) => crate::pty::open_on_master(endpoint, command, term, size).await,
        }
    }

    /// Render the command used by a local mount provider to request SFTP only.
    #[cfg(unix)]
    pub async fn prepare_mount_command(&self, lease: &SshConnectionLease, helper: &Path) -> io::Result<String> {
        let bridge = self.prepare_sftp_bridge(lease).await?;
        Ok(crate::sftp_mount::helper_command(helper, lease.target_id(), lease.generation(), bridge.as_deref()))
    }

    #[cfg(unix)]
    async fn prepare_sftp_bridge(&self, lease: &SshConnectionLease) -> io::Result<Option<String>> {
        match self.verified_transport(lease).await.map_err(io::Error::other)? {
            VerifiedTransport::Managed(connection) => {
                let directory = self.prepare_target_directory(lease.target_id()).map_err(io::Error::other)?;
                connection.prepare_sftp_bridge(&directory, lease.generation()).await.map(Some)
            }
            VerifiedTransport::OpenSsh(_) => Ok(None),
        }
    }

    /// Open a file channel on the currently published lease.
    #[cfg(unix)]
    pub async fn open_sftp(
        &self,
        lease: &SshConnectionLease,
    ) -> io::Result<crate::sftp::SftpFiles> {
        match self.verified_transport(lease).await.map_err(io::Error::other)? {
            VerifiedTransport::OpenSsh(endpoint) => crate::sftp::open_on_master(&endpoint).await,
            VerifiedTransport::Managed(connection) => connection.open_sftp().await,
        }
    }

    #[cfg(unix)]
    pub async fn open_sftp_directory(
        &self,
        lease: &SshConnectionLease,
        path: &str,
    ) -> io::Result<crate::sftp::RemoteDirectory> {
        match self.verified_transport(lease).await.map_err(io::Error::other)? {
            VerifiedTransport::OpenSsh(endpoint) => crate::sftp::open_directory_on_master(&endpoint, path).await,
            VerifiedTransport::Managed(connection) => connection.open_directory(path).await,
        }
    }

    pub async fn execution_identity(
        &self,
        lease: &SshConnectionLease,
    ) -> io::Result<crate::execution_identity::ExecutionIdentity> {
        match self.verified_transport(lease).await.map_err(io::Error::other)? {
            VerifiedTransport::OpenSsh(endpoint) => tokio::time::timeout(CHECK_TIMEOUT, process::channel_identity(endpoint)).await?,
            #[cfg(unix)]
            VerifiedTransport::Managed(connection) => connection.execution_identity().await,
        }
    }

    pub fn aggregate_status<'a>(
        &self,
        target_ids: impl IntoIterator<Item = &'a str>,
    ) -> SshConnectionStatus {
        let statuses = self
            .inner
            .observed_statuses
            .lock()
            .expect("SSH manager status map poisoned");
        let mut aggregate = SshConnectionStatus::Connected;
        for target_id in target_ids {
            let status = statuses
                .get(target_id)
                .map(|observation| observation.status)
                .unwrap_or(SshConnectionStatus::Connecting);
            aggregate = less_healthy_status(aggregate, status);
        }
        aggregate
    }

    pub async fn retire(&self, target_id: &str) {
        let supervisor = self
            .inner
            .supervisors
            .lock()
            .expect("SSH supervisor map poisoned")
            .remove(target_id);
        if let Some(supervisor) = supervisor {
            supervisor.task.abort();
            let _ = supervisor.task.await;
        }
        let entry = self.entry(target_id);
        let mut entry = entry.lock().await;
        if entry.retired {
            return;
        }
        entry.retired = true;
        entry.state = ConnectionState::Dormant;
        self.inner
            .observed_statuses
            .lock()
            .expect("SSH manager status map poisoned")
            .remove(target_id);
        self.inner
            .verified_leases
            .lock()
            .expect("SSH verified lease map poisoned")
            .remove(target_id);
        self.inner
            .latest_startup_failures
            .lock()
            .expect("SSH startup failure map poisoned")
            .remove(target_id);
        let target_dir = target_runtime_directory(&self.inner.runtime_root, target_id);
        cleanup_receipt(&target_dir.join(RECEIPT_NAME));
        let _ = fs::remove_dir(target_dir);
        self.inner.entries.lock().expect("SSH manager entry map poisoned").remove(target_id);
    }

    /// Stop demand before dropping the async runtime; no user Session is killed.
    pub async fn shutdown(&self) {
        self.inner.stopping.store(true, Ordering::Release);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        self.inner.password_keys.revoke_all();
        let mut targets: HashSet<_> = self
            .inner
            .supervisors
            .lock()
            .expect("SSH supervisor map poisoned")
            .keys()
            .cloned()
            .collect();
        targets.extend(self
            .inner
            .entries
            .lock()
            .expect("SSH entry map")
            .keys()
            .cloned());
        for target in targets {
            self.retire(&target).await;
        }
    }

    fn record_status(&self, target_id: &str, status: SshConnectionStatus) {
        self.record_status_with_generation_and_route(target_id, status, None, None, false);
    }

    fn record_connected_lease(
        &self,
        lease: &SshConnectionLease,
        preserves_consumer_identity: bool,
    ) {
        self.inner
            .verified_leases
            .lock()
            .expect("SSH verified lease map poisoned")
            .insert(lease.target_id.clone(), lease.clone());
        self.record_status_with_generation_and_route(
            &lease.target_id,
            SshConnectionStatus::Connected,
            Some(lease.generation),
            Some(lease.route),
            preserves_consumer_identity,
        );
    }

    fn record_status_with_generation_and_route(
        &self,
        target_id: &str,
        status: SshConnectionStatus,
        generation: Option<u64>,
        route: Option<SshRouteKind>,
        preserves_consumer_identity: bool,
    ) {
        if status != SshConnectionStatus::Connected {
            self.inner
                .verified_leases
                .lock()
                .expect("SSH verified lease map poisoned")
                .remove(target_id);
        }
        let observation = SshConnectionObservation {
            status,
            generation,
            route,
        };
        let changed = self
            .inner
            .observed_statuses
            .lock()
            .expect("SSH manager status map poisoned")
            .insert(target_id.to_owned(), observation)
            != Some(observation);
        if changed {
            record_recovery_trace(
                &self.inner,
                "generation_state_published",
                Some(status),
                generation,
                route,
            );
            let _ = self.inner.status_events.send(SshConnectionStatusChange {
                target_id: target_id.to_owned(),
                status,
                generation,
                route,
                preserves_consumer_identity,
            });
        }
    }

    fn record_initial_status(&self, target_id: &str) {
        let inserted = {
            let mut statuses = self
                .inner
                .observed_statuses
                .lock()
                .expect("SSH manager status map poisoned");
            if statuses.contains_key(target_id) {
                false
            } else {
                statuses.insert(
                    target_id.to_owned(),
                    SshConnectionObservation {
                        status: SshConnectionStatus::Connecting,
                        generation: None,
                        route: None,
                    },
                );
                true
            }
        };
        if inserted {
            let _ = self.inner.status_events.send(SshConnectionStatusChange {
                target_id: target_id.to_owned(),
                status: SshConnectionStatus::Connecting,
                generation: None,
                route: None,
                preserves_consumer_identity: false,
            });
        }
    }

    async fn retry_deadline(&self, target_id: &str) -> Option<Instant> {
        let entry = self
            .inner
            .entries
            .lock()
            .expect("SSH manager entry map poisoned")
            .get(target_id)
            .cloned()?;
        let entry = entry.lock().await;
        match &entry.state {
            ConnectionState::Recovering { next_retry, .. } => Some(*next_retry),
            ConnectionState::Dormant | ConnectionState::Online(_) => None,
        }
    }

    fn entry(&self, target_id: &str) -> Arc<Mutex<TargetEntry>> {
        self.inner
            .entries
            .lock()
            .expect("SSH manager entry map poisoned")
            .entry(target_id.to_string())
            .or_insert_with(|| {
                Arc::new(Mutex::new(TargetEntry {
                    instance_id: NEXT_TRANSPORT_OWNER_ID.fetch_add(1, Ordering::Relaxed),
                    retired: false,
                    path_errors:Vec::new(),
                    next_generation: 0,
                    state: ConnectionState::Dormant,
                    lan_upgrade_suppressed_until: None,
                    candidate_gate: Arc::new(Mutex::new(())),
                    network: None,
                    network_revision: 0,
                }))
            })
            .clone()
    }

    /// Probe the draft through normal route selection without creating a master or registry entry.
    pub async fn check_setup_route(
        &self,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<Option<String>, SshConnectionError> {
        self.check_setup_identity(destination, profile).await.map(|(address, _)| address)
    }

    pub async fn check_setup_identity(
        &self,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<(Option<String>, Option<String>), SshConnectionError> {
        self.check_setup_host(destination, profile).await.map(|(host, key)| (host.address, key))
    }

    pub async fn check_setup_host(
        &self,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<(crate::SshHostIdentity, Option<String>), SshConnectionError> {
        self.validate_managed_config(destination, profile)?;
        #[cfg(unix)]
        if let Some(pin) = &self.pinned_host_key {
            let (user, _) = destination.split_once('@').ok_or_else(Self::invalid_managed_host)?;
            let profile = profile.ok_or_else(Self::invalid_managed_host)?;
            let (route, connection) = self.connect_verified(user, profile, pin, None).await?;
            let address = match route {
                SshRoute::Jump { host, port, jump_host_id } => Some(format!("{host}:{port} via {jump_host_id}")),
                direct => direct.proxy_endpoint().map(|(ip, port)| format!("{ip}:{port}")),
            };
            let account = tokio::time::timeout(Duration::from_secs(3), connection.execution_identity())
                .await.ok().and_then(Result::ok);
            let _ = connection.disconnect().await;
            return Ok((crate::SshHostIdentity { address, server_fingerprint: Some(pin.to_string()), server_algorithm: None, account },
                self.identity.as_ref().map(|key| key.fingerprint.clone())));
        }
        let (route, fingerprint, mut host) = self.verified_setup_route(destination, profile).await?;
        if let Some((ip, port)) = route.proxy_endpoint() {
            host.address = Some(format!("{ip}:{port}"));
        }
        Ok((host, fingerprint))
    }

    async fn verified_setup_route(
        &self,
        destination: &str,
        profile: Option<&SshRouteProfile>,
    ) -> Result<(SshRoute, Option<String>, crate::SshHostIdentity), SshConnectionError> {
        if profile.is_some_and(SshRouteProfile::uses_jump_hosts) {
            return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                "A jump route requires Station host-key verification."));
        }
        first_ready(
            &mut self.route_race(profile, true, usize::MAX, |route| async move {
                let mut options = Vec::new();
                add_route_options(&mut options, &route, false);
                let _signing = self.signing_slot(&route).await?;
                let identity = self.identity_options(destination, &options).await
                    .map_err(|_| SshConnectionError::setup_error(crate::SetupProbeFailure::AgentUnavailable))?;
                if let Some(identity) = &identity { options.extend_from_slice(&identity.args); }
                let timeout = if identity.is_some() { 40 } else if route.kind() == SshRouteKind::Lan {
                    3
                } else {
                    10
                };
                match crate::setup::probe(destination, options, self.identity.as_ref().map(|key| key.fingerprint.as_str()), Duration::from_secs(timeout)).await
                {
                    Ok(Ok((fingerprint, host))) => Ok((route, fingerprint, host)),
                    Ok(Err(reason)) => Err(SshConnectionError::setup_error(reason)),
                    Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(SshConnectionError::setup_error(crate::SetupProbeFailure::Timeout)),
                    Err(_) => Err(path_failure("Could not start the SSH check.")),
                }
            }),
        )
        .await
        .map(|(_, value)| value)
    }

    pub async fn install_replacement_key(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        replacement: &crate::DeviceKey,
    ) -> Result<(), SshConnectionError> {
        let key = crate::list_keys(destination, replacement.source).await
            .map_err(|_| path_failure("The new key source is unavailable."))?
            .into_iter().find(|key| key.identity.same_key(replacement))
            .ok_or_else(|| path_failure("The new public key is unavailable on this device."))?;
        self.change_key_authorization(target_id, destination, profile, crate::setup::install_public_key_command(&key)).await
    }

    pub async fn remove_replaced_key(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        previous: &crate::DeviceKey,
    ) -> Result<(), SshConnectionError> {
        let replacement = self.identity.as_ref().filter(|key| key.fingerprint != previous.fingerprint)
            .filter(|key| key.validate() && previous.validate())
            .ok_or_else(|| path_failure("A different verified replacement key is required."))?;
        self.change_key_authorization(target_id, destination, profile, crate::setup::remove_public_key_command(previous, replacement)).await
    }

    async fn change_key_authorization(
        &self,
        target_id: &str,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        command: String,
    ) -> Result<(), SshConnectionError> {
        // Race only read-only handshakes. Send the change to the winning route once.
        #[cfg(unix)]
        if let Some(pin) = &self.pinned_host_key {
            self.validate_managed_config(destination, profile)?;
            let (user, _) = destination.split_once('@').ok_or_else(Self::invalid_managed_host)?;
            let profile = profile.ok_or_else(Self::invalid_managed_host)?;
            let (_, connection) = self.connect_verified(user, profile, pin, Some(target_id)).await?;
            let command = crate::setup::authorization_receipt_command(&command);
            let output = tokio::time::timeout(Duration::from_secs(40), connection.exec(&command, 16 * 1024, &[])).await;
            let _ = connection.disconnect().await;
            return match output {
                Ok(Ok(result)) if result.exit == crate::SshCommandExit::Code(0)
                    && result.stdout == crate::setup::AUTHORIZATION_RECEIPT => Ok(()),
                Ok(Ok(_)) => Err(path_failure("The remote account did not confirm the change. Check its authorized_keys or ask its administrator.")),
                _ => Err(path_failure("The remote outcome is unknown. Recheck before retrying.")),
            };
        }
        let (route, _, _) = self.verified_setup_route(destination, profile).await?;
        let mut options = Vec::new();
        add_route_options(&mut options, &route, false);
        let _signing = self.signing_slot(&route).await?;
        let identity = self.identity_options(destination, &options).await
            .map_err(|_| SshConnectionError::setup_error(crate::SetupProbeFailure::AgentUnavailable))?
            .ok_or_else(|| path_failure("Select the key used to authorize this change."))?;
        options.extend_from_slice(&identity.args);
        match crate::setup::change_authorization(destination, options, command).await {
            Ok(true) => Ok(()),
            Ok(false) => Err(path_failure("The remote account did not confirm the change. Check its authorized_keys or ask its administrator.")),
            Err(_) => Err(path_failure("The remote outcome is unknown. Recheck before retrying.")),
        }
    }

    pub async fn setup_login_route(
        &self,
        destination: &str,
        profile: Option<&SshRouteProfile>,
        trust_only: bool,
    ) -> Result<String, SshConnectionError> {
        if profile.is_some_and(SshRouteProfile::uses_jump_hosts) {
            return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                "Use Station host-key verification to prepare a jump route."));
        }
        let key = match self.identity.as_ref().filter(|_| !trust_only) {
            Some(key) => Some(crate::list_keys(destination, key.source).await
                .map_err(|_|path_failure("The selected SSH agent is unavailable."))?
                .into_iter().find(|entry| entry.identity.same_key(key))
                .ok_or_else(||path_failure("The selected public key is unavailable on this device."))?),
            None => None,
        };
        let result = first_ready(
            &mut self.route_race(profile, true, usize::MAX, |route| {
                let key = key.as_ref();
                async move {
                    let mut options = Vec::new();
                    #[cfg(unix)]
                    if let Some(pin) = profile.and_then(SshRouteProfile::managed_host_key) {
                        // The setup PTY runs OpenSSH, which has no access to Station's pin.
                        // Export only the matching public key to this invocation.
                        if trust_only || key.is_none() { return Err(Self::invalid_managed_host()); }
                        let (_, server) = self.read_server_key(route.clone()).await?;
                        options = crate::setup::pinned_enrollment_options(&server, pin)
                            .ok_or_else(|| SshConnectionError::setup_error(crate::SetupProbeFailure::ChangedHostKey))?;
                    }
                    add_route_options(&mut options, &route, key.is_none());
                    if trust_only {
                        return crate::setup::trust_command(destination, options).map_err(|_| master_unavailable());
                    }
                    match key {
                        Some(key) => crate::setup::enrollment_command(destination,options,key),
                        None => crate::setup::login_command(destination,options),
                    }.map_err(|_| master_unavailable())
                }
            }),
        )
        .await
        .map(|(_, value)| value);
        result
    }

    async fn start_route(
        &self,
        target_id: &str,
        destination: &str,
        generation: u64,
        target_dir: &Path,
        route_profile: Option<&SshRouteProfile>,
        route: SshRoute,
    ) -> Result<OnlineConnection, SshConnectionError> {
        if !route_profile_matches_kind(route.kind(), route_profile) {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the SSH route does not match its configured profile",
            ));
        }
        if let SshRoute::Jump { jump_host_id, .. } = &route {
            if self.pinned_host_key.is_none() || jump_host_id == target_id {
                return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                    "A jump route requires a distinct Station-managed jump host."));
            }
        }
        #[cfg(unix)]
        if let Some(fingerprint) = &self.pinned_host_key {
            let (user, _) = destination.split_once('@').ok_or_else(Self::invalid_managed_host)?;
            let connection = self.connect_pinned_route(user, fingerprint, route.clone(), Some(target_id)).await?;
            return Ok(OnlineConnection {
                connection_id: self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed),
                rank: 0,
                spec: ConnectionSpec {
                    target_id: target_id.to_owned(),
                    destination: destination.to_owned(),
                    destination_fingerprint: self.connection_fingerprint(destination, route_profile),
                    generation,
                    route_profile: route_profile.cloned(),
                    route,
                },
                transport: OnlineTransport::Managed(Arc::new(connection)),
                retry_attempt: 0,
                connected_at: Instant::now(),
            });
        }
        let attempt_id = self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed);
        let control_socket = master_socket_path(target_dir, generation, route.socket_tag(), attempt_id);
        let control_socket_string = control_socket.to_string_lossy();
        if !crate::is_canonical_ssh_control_socket(&control_socket_string)
            || control_socket_string.len() + OPENSSH_TEMP_SUFFIX_BUDGET
                > MAX_CONTROL_SOCKET_PATH_LEN
        {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "the private SSH control socket path is invalid or too long",
            ));
        }
        prepare_control_socket(&control_socket)?;
        let _signing = self.signing_slot(&route).await?;
        let mut route_options = Vec::new();
        add_route_options(&mut route_options, &route, false);
        self.require_key_release()?;
        let identity = self.identity_options(destination,&route_options).await?;
        let timeout = if identity.is_some() { STARTUP_TIMEOUT } else if route.kind() == SshRouteKind::Lan {
            LAN_CANDIDATE_TIMEOUT
        } else {
            STARTUP_TIMEOUT
        };
        let result = tokio::time::timeout(
            timeout,
            self.start_and_verify(MasterSpec {
                identity: self.identity.clone(),
                identity_args: identity.as_ref().map(|v| v.args.clone()).unwrap_or_default(),
                target_id: target_id.to_owned(),
                destination: destination.to_owned(),
                destination_fingerprint: access_fingerprint(destination, route_profile, self.identity.as_ref()),
                generation,
                control_socket,
                route_profile: route_profile.cloned(),
                route,
            }),
        )
        .await
        .map_err(|_| path_failure("SSH authentication or control socket timed out."))?;
        if result.as_ref().is_err_and(|e| e.message == process::SIGNING_DECLINED) {
            if let Some(key) = &self.identity {
                self.inner.released_keys.lock().expect("SSH key admission").remove(key);
            }
        }
        result
    }

    #[tracing::instrument(
        target = "polar_station_operation",
        name = "wan_resolution",
        skip_all,
        fields(component = "SSH", outcome = "cancelled")
    )]
    async fn resolve_wan_cached(
        &self,
        host: &str,
        providers: &[String],
    ) -> Result<Vec<Ipv4Addr>, SshConnectionError> {
        let key = (host.to_ascii_lowercase(), providers.to_vec());
        if let Some(cached) = self
            .inner
            .wan_cache
            .lock()
            .expect("WAN route cache poisoned")
            .get(&key)
            .filter(|cached| cached.expires_at > StdInstant::now())
            .cloned()
        {
            tracing::info!(target: "polar_station_operation", component="SSH", event="wan_dns_cache_hit");
            tracing::Span::current().record("outcome", "cached");
            return Ok(cached.addresses);
        }
        tracing::info!(target: "polar_station_operation", component="SSH", event="wan_dns_execute");
        let resolved = self
            .inner
            .route_backend
            .resolve_wan(host, &providers.iter().map(|name| match name.as_str() { "google" => Ok(DohProvider::Google), "cloudflare" => Ok(DohProvider::Cloudflare), _ => Err(master_unavailable()) }).collect::<Result<Vec<_>,_>>()?)
            .await
            .map_err(|_| {
                tracing::Span::current().record("outcome", "failed");
                path_failure("Could not resolve this host using its DNS providers.")
            })?;
        if resolved.addresses.is_empty() {
            tracing::Span::current().record("outcome", "failed");
            return Err(path_failure("DNS returned no usable address."));
        }
        self.inner
            .wan_cache
            .lock()
            .expect("WAN route cache poisoned")
            .insert(
                key,
                CachedWanRoute {
                    addresses: resolved.addresses.clone(),
                    expires_at: StdInstant::now() + resolved.ttl,
                },
            );
        tracing::Span::current().record("outcome", "ok");
        tracing::info!(target: "polar_station_operation", component="SSH", event="wan_dns_completed", count=resolved.addresses.len());
        Ok(resolved.addresses)
    }

    async fn retire_route_generation(
        &self,
        lease: &SshConnectionLease,
        suppress_lan_upgrade: bool,
        master_failed: bool,
    ) -> Result<(), SshConnectionError> {
        let entry = self
            .inner
            .entries
            .lock()
            .expect("SSH manager entry map poisoned")
            .get(&lease.target_id)
            .cloned()
            .ok_or_else(master_unavailable)?;
        let mut entry = entry.lock().await;
        let previous = std::mem::replace(&mut entry.state, ConnectionState::Dormant);
        let ConnectionState::Online(online) = previous else {
            entry.state = previous;
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the SSH route generation changed before network recovery",
            ));
        };
        if !self.owns_lease(&online, lease) {
            entry.state = ConnectionState::Online(online);
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::GenerationStale,
                "the SSH route generation changed before network recovery",
            ));
        }
        let next_state = if master_failed {
            online.failed_state()
        } else {
            ConnectionState::Recovering {
                attempt: online.retry_attempt,
                next_retry: Instant::now(),
            }
        };
        drop(online);
        entry.state = next_state;
        if suppress_lan_upgrade {
            entry.lan_upgrade_suppressed_until = Some(Instant::now() + LAN_UPGRADE_HOLDOFF);
        }
        self.record_status(&lease.target_id, SshConnectionStatus::Recovering);
        Ok(())
    }

    

    

    async fn start_and_verify(
        &self,
        spec: MasterSpec,
    ) -> Result<OnlineConnection, SshConnectionError> {
        let readiness =
            socket_readiness::SocketReadiness::new(&spec.control_socket).map_err(|error| {
                record_startup_failure(
                    &self.inner,
                    &spec.target_id,
                    "socket_readiness_register",
                    error.raw_os_error(),
                );
                master_unavailable()
            })?;
        tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_master_spawn_execute", target_id=spec.target_id.as_str(), generation=spec.generation);
        let mut master = self.inner.backend.spawn_master(&spec).map_err(|error| {
            record_startup_failure(
                &self.inner,
                &spec.target_id,
                "master_spawn",
                error.raw_os_error(),
            );
            master_unavailable()
        })?;
        tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_master_spawned", target_id=spec.target_id.as_str(), generation=spec.generation, child_pid=master.pid());
        let mut exited = master.exit_notification();
        let wait = async {
            loop {
                if !master.is_alive().map_err(|error| {
                    record_startup_failure(
                        &self.inner,
                        &spec.target_id,
                        "master_liveness",
                        error.raw_os_error(),
                    );
                    master_unavailable()
                })? {
                    record_startup_failure(
                        &self.inner,
                        &spec.target_id,
                        "master_exited_before_ready",
                        None,
                    );
                    return Err(process::startup_error(master.exit_report()));
                }
                tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_socket_inspect", target_id=spec.target_id.as_str(), generation=spec.generation);
                if verify_control_socket(&spec.control_socket).is_ok() {
                    tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_control_socket_observed");
                    tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_master_check_execute", target_id=spec.target_id.as_str(), generation=spec.generation);
                    self.inner
                        .backend
                        .check_master(&spec)
                        .await
                        .map_err(|error| {
                            record_startup_failure(
                                &self.inner,
                                &spec.target_id,
                                "master_check",
                                error.raw_os_error(),
                            );
                            master_unavailable()
                        })?;
                    tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_master_verified");
                    return Ok(());
                }
                tokio::select! {
                    _ = wait_for_master_exit(&mut exited) => {
                        record_startup_failure(&self.inner, &spec.target_id, "master_exited_before_ready", None);
                        return Err(process::startup_error(master.exit_report()));
                    },
                    changed = readiness.changed() => { changed.map_err(|error| {
                        record_startup_failure(&self.inner, &spec.target_id, "socket_readiness_wait", error.raw_os_error());
                        master_unavailable()
                    })?; },
                }
                tracing::info!(target: "polar_station_operation", component="SSH", event="ssh_socket_wake", target_id=spec.target_id.as_str(), generation=spec.generation);
            }
        };
        tokio::time::timeout(STARTUP_TIMEOUT, wait)
            .await
            .map_err(|_| {
                record_startup_failure(&self.inner, &spec.target_id, "startup_deadline", None);
                master_unavailable()
            })??;
        Ok(OnlineConnection {
            connection_id: self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed),
            rank:0,
            transport: OnlineTransport::OpenSsh(OpenSshConnection {
                identity: spec.identity,
                socket_generation: spec.generation,
                control_socket: spec.control_socket,
                master,
            }),
            spec: ConnectionSpec {
                target_id: spec.target_id,
                destination: spec.destination,
                destination_fingerprint: spec.destination_fingerprint,
                generation: spec.generation,
                route_profile: spec.route_profile,
                route: spec.route,
            },
            retry_attempt: 0,
            connected_at: Instant::now(),
        })
    }

    fn owns_lease(&self, online: &OnlineConnection, lease: &SshConnectionLease) -> bool {
        lease.manager_instance_id == self.inner.instance_id
            && lease.connection_id == online.connection_id
            && lease.target_id == online.spec.target_id
            && lease.generation == online.spec.generation
    }

    fn lease(&self, online: &OnlineConnection, supervisor_instance_id: u64) -> SshConnectionLease {
        let (open_ssh, exited, negotiated_algorithms) = match &online.transport {
            OnlineTransport::OpenSsh(open_ssh) => (
                Some(OpenSshLease { master_pid: open_ssh.master.pid(), control_socket: open_ssh.control_socket.clone() }),
                open_ssh.master.exit_notification(),
                open_ssh.master.negotiated_algorithms(),
            ),
            #[cfg(unix)]
            OnlineTransport::Managed(connection) => (None, connection.exit_notification(), connection.negotiated_algorithms.clone()),
        };
        SshConnectionLease {
            target_id: online.spec.target_id.clone(),
            generation: online.spec.generation,
            supervisor_instance_id,
            manager_instance_id: self.inner.instance_id,
            connection_id: online.connection_id,
            destination: online.spec.destination.clone(),
            destination_fingerprint: online.spec.destination_fingerprint.clone(),
            open_ssh,
            #[cfg(unix)]
            managed: match &online.transport {
                OnlineTransport::Managed(connection) => Some(Arc::downgrade(connection)),
                OnlineTransport::OpenSsh(_) => None,
            },
            route: online.spec.route.kind(),
            network_endpoint: online.spec.route.proxy_endpoint().map(|(address, port)| format!("{address}:{port}")),
            operation_id: self.inner.next_operation_id.fetch_add(1, Ordering::Relaxed),
            exited,
            negotiated_algorithms,
        }
    }

    fn validate_managed_config(&self, destination: &str, profile: Option<&SshRouteProfile>) -> Result<(), SshConnectionError> {
        if self.identity.as_ref().is_some_and(|key| key.source.requires_station_ssh())
            && self.pinned_host_key.is_none()
        {
            return Err(SshConnectionError::new(
                SshConnectionErrorCode::InvalidTarget,
                "This key requires Polar SSH and a verified server key.",
            ));
        }
        if let Some(pin) = profile.and_then(SshRouteProfile::managed_host_key) {
            if self.pinned_host_key.as_deref() != Some(pin) {
                return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                    "The configured Polar SSH server key is required."));
            }
        }
        if let Some((_, problem)) = profile.and_then(|routes| {
            (routes.managed_host_key().is_some() || self.pinned_host_key.is_none())
                .then(|| routes.connection_problem(destination))
                .flatten()
        }) {
            return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget, problem));
        }
        if self.pinned_host_key.is_none() && profile.is_some_and(SshRouteProfile::uses_jump_hosts) {
            return Err(SshConnectionError::new(SshConnectionErrorCode::InvalidTarget,
                "Polar SSH jump routes require the russh backend."));
        }
        #[cfg(unix)]
        if self.pinned_host_key.is_some()
            && (!profile.is_some_and(SshRouteProfile::validate)
                || !destination.split_once('@').is_some_and(|(user, _)| Self::valid_managed_user(user)))
        {
            return Err(Self::invalid_managed_host());
        }
        #[cfg(not(unix))]
        let _ = (destination, profile);
        Ok(())
    }

    fn connection_fingerprint(&self, destination: &str, profile: Option<&SshRouteProfile>) -> String {
        let fingerprint = access_fingerprint(destination, profile, self.identity.as_ref());
        let Some(pin) = &self.pinned_host_key else { return fingerprint };
        let mut hash = Sha256::new();
        hash.update(b"polar-russh\0");
        hash.update(fingerprint);
        hash.update(pin.as_bytes());
        #[cfg(unix)]
        if let Some(profile) = profile {
            for address in profile.addresses() {
                if let Some(jump) = address.jump_host_id.as_ref().and_then(|id| self.jump_hosts.get(id)) {
                    hash.update(access_fingerprint(&jump.destination, Some(&jump.routes), Some(&jump.identity)));
                    hash.update(jump.host_fingerprint.as_bytes());
                }
            }
        }
        format!("{:x}", hash.finalize())
    }

    fn connection_target_directory(&self, target_id: &str) -> Result<PathBuf, SshConnectionError> {
        if self.pinned_host_key.is_some() {
            Ok(target_runtime_directory(&self.inner.runtime_root, target_id))
        } else {
            self.prepare_target_directory(target_id)
        }
    }

    fn prepare_target_directory(&self, target_id: &str) -> Result<PathBuf, SshConnectionError> {
        create_private_directory(&self.inner.runtime_root)?;
        let target_dir = target_runtime_directory(&self.inner.runtime_root, target_id);
        create_private_directory(&target_dir)?;
        Ok(target_dir)
    }
}

pub fn platform_ssh_runtime_root() -> PathBuf {
    // Explicit test/runtime isolation applies on macOS too. Its default TMPDIR
    // is too long for OpenSSH; callers must choose a short private XDG root.
    if let Some(runtime_root) = std::env::var_os("XDG_RUNTIME_DIR") {
        return PathBuf::from(runtime_root).join("polar-tmux").join("ssh");
    }
    #[cfg(target_os = "macos")]
    {
        // macOS TMPDIR paths are long enough that OpenSSH's temporary
        // ControlMaster listener suffix can overflow sockaddr_un.
        // /tmp remains safe because every descendant is created owner-only
        // and revalidated before use.
        // SAFETY: geteuid has no arguments and is thread-safe.
        let uid = unsafe { libc::geteuid() };
        PathBuf::from("/tmp")
            .join(format!("polar-tmux-{uid}"))
            .join("ssh")
    }
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(unix)]
        let fallback = {
            // SAFETY: geteuid has no arguments and is thread-safe.
            let uid = unsafe { libc::geteuid() };
            std::env::temp_dir()
                .join(format!("polar-tmux-{uid}"))
                .join("ssh")
        };
        #[cfg(not(unix))]
        let fallback = std::env::temp_dir().join("polar-tmux").join("ssh");
        fallback
    }
}

fn valid_target_id(target_id: &str) -> bool {
    !target_id.is_empty()
        && target_id.len() <= 64
        && target_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn validate_target(target_id: &str, destination: &str) -> Result<(), SshConnectionError> {
    if !valid_target_id(target_id) || !crate::is_canonical_ssh_destination(destination) {
        return Err(SshConnectionError::new(
            SshConnectionErrorCode::InvalidTarget,
            "the configured SSH target is invalid",
        ));
    }
    Ok(())
}



fn route_destination_fingerprint(destination: &str, profile: Option<&SshRouteProfile>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(destination.as_bytes());
    if let Some(profile) = profile {
        hasher.update([0]);
        if let Ok(encoded) = serde_json::to_vec(profile) {
            hasher.update(encoded);
        }
    }
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn access_fingerprint(destination: &str, profile: Option<&SshRouteProfile>, identity: Option<&crate::DeviceKey>) -> String {
    let route = route_destination_fingerprint(destination, profile);
    let Some(identity) = identity else { return route };
    let mut hasher = Sha256::new();
    hasher.update(route.as_bytes());
    hasher.update(serde_json::to_vec(identity).expect("SSH public identity is serializable"));
    format!("{:x}", hasher.finalize())
}

fn route_profile_matches_kind(route: SshRouteKind, profile: Option<&SshRouteProfile>) -> bool {
    match (route, profile) {
        (SshRouteKind::Opaque, None) => true,
        (SshRouteKind::Lan | SshRouteKind::Wan, Some(profile)) => profile.validate(),
        (SshRouteKind::Jump, Some(profile)) => profile.validate() && profile.uses_jump_hosts(),
        _ => false,
    }
}

fn receipt_configuration_fingerprint_matches(
    identity: Option<&crate::DeviceKey>,
    destination: &str,
    fingerprint: &str,
    route: SshRouteKind,
    profile: Option<&SshRouteProfile>,
) -> bool {
    route_profile_matches_kind(route, profile)
        && fingerprint == access_fingerprint(destination, profile, identity)
}

fn target_runtime_directory(runtime_root: &Path, target_id: &str) -> PathBuf {
    let digest = Sha256::digest(target_id.as_bytes());
    let bounded_name = digest[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    runtime_root.join(bounded_name)
}

fn retry_delay(attempt: usize) -> Duration {
    RETRY_DELAYS[attempt.saturating_sub(1).min(RETRY_DELAYS.len() - 1)]
}

fn transport_generation_is_after(
    current: &SshTransportGenerationV1,
    after: Option<&SshTransportGenerationV1>,
) -> bool {
    match after {
        None => true,
        Some(previous) if current.supervisor_instance_id != previous.supervisor_instance_id => true,
        Some(previous) => current.generation > previous.generation,
    }
}

fn recovery_status(attempt: usize) -> SshConnectionStatus {
    if attempt >= RETRY_DELAYS.len() {
        SshConnectionStatus::Offline
    } else {
        SshConnectionStatus::Recovering
    }
}

fn less_healthy_status(
    left: SshConnectionStatus,
    right: SshConnectionStatus,
) -> SshConnectionStatus {
    fn priority(status: SshConnectionStatus) -> u8 {
        match status {
            SshConnectionStatus::Connected => 0,
            SshConnectionStatus::Connecting => 1,
            SshConnectionStatus::Recovering => 2,
            SshConnectionStatus::Offline => 3,
        }
    }
    if priority(right) > priority(left) {
        right
    } else {
        left
    }
}

fn path_failure(reason:&'static str)->SshConnectionError {
    SshConnectionError::new(SshConnectionErrorCode::MasterUnavailable,reason)
}

fn master_unavailable() -> SshConnectionError {
    SshConnectionError::new(
        SshConnectionErrorCode::MasterUnavailable,
        "the shared SSH master is unavailable; retry the operation",
    )
}

fn create_private_directory(path: &Path) -> Result<(), SshConnectionError> {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(ownership_conflict());
        }
    } else {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(path).map_err(|_| ownership_conflict())?;
    }
    #[cfg(unix)]
    {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|_| ownership_conflict())?;
        let metadata = fs::symlink_metadata(path).map_err(|_| ownership_conflict())?;
        // SAFETY: geteuid has no arguments and is thread-safe.
        let uid = unsafe { libc::geteuid() };
        if metadata.uid() != uid
            || metadata.permissions().mode() & 0o077 != 0
            || metadata.file_type().is_symlink()
            || !metadata.is_dir()
        {
            return Err(ownership_conflict());
        }
    }
    Ok(())
}

fn prepare_control_socket(path: &Path) -> Result<(), SshConnectionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            #[cfg(unix)]
            {
                // SAFETY: geteuid has no arguments and is thread-safe.
                let uid = unsafe { libc::geteuid() };
                if metadata.uid() != uid
                    || metadata.file_type().is_symlink()
                    || !metadata.file_type().is_socket()
                {
                    return Err(ownership_conflict());
                }
            }
            fs::remove_file(path).map_err(|_| ownership_conflict())
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(ownership_conflict()),
    }
}

pub(crate) fn verify_control_socket(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no arguments and is thread-safe.
        let uid = unsafe { libc::geteuid() };
        if metadata.uid() != uid
            || metadata.file_type().is_symlink()
            || !metadata.file_type().is_socket()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SSH control socket ownership is invalid",
            ));
        }
    }
    Ok(())
}

fn cleanup_control_socket(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        #[cfg(unix)]
        {
            // SAFETY: geteuid has no arguments and is thread-safe.
            let uid = unsafe { libc::geteuid() };
            if metadata.uid() != uid
                || metadata.file_type().is_symlink()
                || !metadata.file_type().is_socket()
            {
                return;
            }
        }
        let _ = fs::remove_file(path);
    }
}

fn cleanup_receipt(path: &Path) {
    if let Ok(metadata) = fs::symlink_metadata(path) {
        #[cfg(unix)]
        {
            // SAFETY: geteuid has no arguments and is thread-safe.
            let uid = unsafe { libc::geteuid() };
            if metadata.uid() != uid || metadata.file_type().is_symlink() || !metadata.is_file() {
                return;
            }
        }
        let _ = fs::remove_file(path);
    }
}

/// Only the short rename runs under the connection state lock. Dropping an
/// unpublished candidate removes its private temporary file, even on cancellation.
struct PreparedReceipt {
    temporary: PathBuf,
    final_path: PathBuf,
}

impl PreparedReceipt {
    fn write(
        temporary: PathBuf,
        final_path: PathBuf,
        bytes: Vec<u8>,
    ) -> Result<Self, SshConnectionError> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&temporary).map_err(|_| ownership_conflict())?;
        let prepared = Self {
            temporary,
            final_path,
        };
        std::io::Write::write_all(&mut file, &bytes).map_err(|_| ownership_conflict())?;
        file.sync_all().map_err(|_| ownership_conflict())?;
        Ok(prepared)
    }

    fn publish(self) -> Result<(), SshConnectionError> {
        fs::rename(&self.temporary, &self.final_path).map_err(|_| ownership_conflict())
    }
}

impl Drop for PreparedReceipt {
    fn drop(&mut self) {
        cleanup_receipt(&self.temporary);
    }
}

#[tracing::instrument(
    target = "polar_station_operation",
    name = "ssh_receipt_prepare",
    skip_all,
    fields(component = "SSH")
)]
async fn prepare_candidate_receipt(
    candidate: Result<OnlineConnection, SshConnectionError>,
    target_dir: &Path,
) -> Result<(OnlineConnection, Option<PreparedReceipt>), SshConnectionError> {
    let online = candidate?;
    let open_ssh = match &online.transport {
        OnlineTransport::OpenSsh(open_ssh) => open_ssh,
        #[cfg(unix)]
        OnlineTransport::Managed(_) => return Ok((online, None)),
    };
    let bytes = serde_json::to_vec(&OwnershipReceipt {
        identity: open_ssh.identity.as_ref(),
        socket_generation:(open_ssh.socket_generation != online.spec.generation).then_some(open_ssh.socket_generation),
        target_id: &online.spec.target_id,
        generation: online.spec.generation,
        master_pid: open_ssh.master.pid(),
        destination: &online.spec.destination,
        destination_fingerprint: &online.spec.destination_fingerprint,
        control_socket: &open_ssh.control_socket,
        route: online.spec.route.kind(),
        route_profile: online.spec.route_profile.as_ref(),
    })
    .map_err(|_| ownership_conflict())?;
    static NEXT_RECEIPT: AtomicU64 = AtomicU64::new(1);
    let temporary = target_dir.join(format!(
        ".{RECEIPT_NAME}.{}.{}.{}.tmp",
        online.spec.generation,
        std::process::id(),
        NEXT_RECEIPT.fetch_add(1, Ordering::Relaxed),
    ));
    let final_path = target_dir.join(RECEIPT_NAME);
    let receipt =
        tokio::task::spawn_blocking(move || PreparedReceipt::write(temporary, final_path, bytes))
            .await
            .map_err(|_| ownership_conflict())??;
    Ok((online, Some(receipt)))
}

#[cfg(unix)]
pub(crate) fn run_sftp_channel_before_exec(target_id: &str, generation: u64, ssh_args: &[String], before_exec: impl FnOnce()) -> io::Result<()> {
    let span = tracing::info_span!(target:"polar_station_operation", "resource_sftp_prepare",
        component="Resources", target_id, generation, outcome="failed");
    let entered = span.enter();
    normalize_sftp_channel_args(ssh_args)?;
    if target_id.is_empty()
        || target_id.len() > 64
        || !target_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid SSH target ID",
        ));
    }
    tracing::info!(target:"polar_station_operation", event="resource_sftp_arguments_validated");
    let runtime_root = platform_ssh_runtime_root();
    let target_dir = target_runtime_directory(&runtime_root, target_id);
    let receipt_path = target_dir.join(RECEIPT_NAME);
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = options.open(&receipt_path)?;
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no arguments and is thread-safe.
    let uid = unsafe { libc::geteuid() };
    if metadata.uid() != uid || !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH ownership receipt is not private",
        ));
    }
    let receipt: OwnedReceipt = serde_json::from_reader(file)?;
    tracing::info!(target:"polar_station_operation", event="resource_sftp_receipt_read");
    if receipt.target_id != target_id
        || receipt.generation != generation
        || receipt.socket_generation.is_some_and(|start|start == 0 || start > generation)
        || !socket_matches_receipt(
            &receipt.control_socket,
            &target_dir,
            receipt.socket_generation.unwrap_or(generation),
            receipt.route,
        )
        || !receipt_configuration_fingerprint_matches(
            receipt.identity.as_ref(),
            &receipt.destination,
            &receipt.destination_fingerprint,
            receipt.route,
            receipt.route_profile.as_ref(),
        )
        || !crate::is_canonical_ssh_destination(&receipt.destination)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "SSH ownership receipt does not match the requested generation",
        ));
    }
    tracing::info!(target:"polar_station_operation", event="resource_sftp_receipt_validated");
    verify_control_socket(&receipt.control_socket)?;
    // SAFETY: signal 0 performs a liveness/permission check and does not mutate
    // the process.
    if unsafe { libc::kill(receipt.master_pid as i32, 0) } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::ConnectionAborted,
            "SSH master process is not available",
        ));
    }
    tracing::info!(target:"polar_station_operation", event="resource_sftp_socket_and_owner_validated");

    use std::os::unix::process::CommandExt;
    span.record("outcome", "ok");
    tracing::info!(target:"polar_station_operation", event="resource_sftp_exec_requested");
    drop(entered);
    drop(span);
    // exec replaces the process without invoking atexit. Seal the existing
    // bounded trace before handing the already-owned channel to OpenSSH.
    before_exec();
    let endpoint = crate::SshEndpoint::managed(
        receipt.destination,
        receipt.control_socket.to_string_lossy(),
    )?;
    let command = endpoint.sftp_command();
    let error = std::process::Command::new(command.program)
        .args(command.args)
        .exec();
    Err(error)
}

#[cfg(unix)]
pub(crate) async fn connect_sftp_bridge(
    target_id: &str, generation: u64, token: &str, args: &[String],
) -> io::Result<tokio::net::UnixStream> {
    normalize_sftp_channel_args(args)?;
    validate_target(target_id, "localhost").map_err(io::Error::other)?;
    let root = platform_ssh_runtime_root();
    crate::sftp_bridge::connect(&root, &target_runtime_directory(&root, target_id), generation, token).await
}

#[cfg(unix)]
fn normalize_sftp_channel_args(ssh_args: &[String]) -> io::Result<[String; 2]> {
    let direct = ssh_args == ["-s", "sftp"];
    let sshfs = ssh_args
        == [
            "-x",
            "-a",
            "-oClearAllForwardings=yes",
            "-2",
            "polar-resource",
            "-s",
            "sftp",
        ]
        || ssh_args
            == [
                "-x",
                "-a",
                "-oClearAllForwardings=yes",
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=2",
                "-2",
                "polar-resource",
                "-s",
                "sftp",
            ];
    if !direct && !sshfs {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "only the SFTP subsystem is permitted",
        ));
    }
    Ok(["-s".to_owned(), "sftp".to_owned()])
}

fn ownership_conflict() -> SshConnectionError {
    SshConnectionError::new(
        SshConnectionErrorCode::OwnershipConflict,
        "the private SSH runtime path is not safely owned by this Host user",
    )
}



// The private SSH root already owns every target. A fixed-size socket here
// leaves space for OpenSSH's temporary suffix even as both counters grow.
// Concurrent candidates retain their full, distinct operation IDs.
fn master_socket_path(directory: &Path, generation: u64, tag: &str, attempt: u64) -> PathBuf {
    let digest = Sha256::new()
        .chain_update(directory.as_os_str().as_encoded_bytes())
        .chain_update(generation.to_be_bytes())
        .chain_update(tag)
        .finalize();
    let prefix = format!("{digest:x}");
    directory.parent().expect("target directory has a private root")
        .join(format!("{}-{attempt:016x}", &prefix[..24]))
}

// Producer and consumers share the exact socket identity grammar. Legacy names
// are accepted only for the same private directory, route and generation.
fn control_socket_name(generation: u64, route: &str, attempt: Option<u64>) -> String {
    match attempt {
        Some(attempt) => format!("g{generation}{route}-{attempt:x}.sock"),
        None => format!("g{generation}{route}.sock"),
    }
}

fn socket_matches_receipt(
    path: &Path,
    directory: &Path,
    generation: u64,
    route: SshRouteKind,
) -> bool {
    let tag = match route {
        SshRouteKind::Opaque => "o",
        SshRouteKind::Lan => "l",
        SshRouteKind::Wan => "w",
        SshRouteKind::Jump => return false,
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if path.parent() != Some(directory) {
        return directory.parent().is_some() && path.parent() == directory.parent()
            && name.rsplit_once('-')
                .and_then(|(_, attempt)| u64::from_str_radix(attempt, 16).ok())
                .is_some_and(|attempt| path == master_socket_path(directory, generation, tag, attempt));
    }
    if name == control_socket_name(generation, tag, None) {
        return true;
    }
    let prefix = format!("g{generation}{tag}-");
    name.strip_prefix(&prefix)
        .and_then(|name| name.strip_suffix(".sock"))
        .filter(|value| !value.is_empty())
        .and_then(|value| u64::from_str_radix(value, 16).ok())
        .is_some_and(|attempt| name == control_socket_name(generation, tag, Some(attempt)))
}


