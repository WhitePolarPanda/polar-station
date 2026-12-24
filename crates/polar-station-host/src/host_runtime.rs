


use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    env,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use axum::{
    extract::{ws::Message, ws::WebSocket, ws::WebSocketUpgrade, State},
    response::IntoResponse,
    routing::get,
    Json, Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};



use polar_station_runtime::target_registry::{protocol_failure, ClientPolicy, DispatchOutcome};
use polar_station_protocol::{
    derive_production_session_keys, production_pairing_proof_base64,
    verify_production_pairing_proof, ApplicationStateApiV1, ClientApplicationMessage,
    ClientCommand, ClientEnvelope, CompanionPairingPayloadV1, EncryptedFrameReader,
    EncryptedFrameWriter, ExecutionTarget, FrameDirection, FrontendActionName, FrontendCapability,
    FrontendCommand, FrontendCompletion, FrontendCompletionStatus, HostApplicationMessage,
    HostCapabilities, HostDescriptor, HostEnvelope, HostPlatform, HostResult, LocalClientFrame,
    LocalHostFrame, MobileCommandPolicy, MobileTmuxSnapshot, PairingClientMessage, PairingHostMessage, PairingProofDirection,
    PairingTranscript, ProtocolError, TerminalBridgeHelloV1, TmuxTopologySnapshot, WorkspaceApiV1,
    WorkspaceCommandV1, WorkspaceRequestEnvelopeV1, WorkspaceResponseEnvelopeV1, WorkspaceResultV1,
    PROTOCOL_VERSION, SESSION_RUNTIME_API_VERSION, WORKSPACE_API_VERSION,
};
use rand_core::{OsRng, RngCore};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::{mpsc, oneshot, Mutex, Semaphore};
use tracing::{info, warn, Instrument};

use crate::{
    discovery::DiscoveryAdvertisement,
    host::{
        application_state::ApplicationStatePublisher, control_center_service::ControlCenterService,
        inbox_service::InboxService, resource_service::ResourceService,
        session_fact_provider::TargetRegistrySessionFactProvider,
        session_lifecycle::SessionLifecycle, session_monitor::SessionMonitorSupervisor,
        session_registry::SessionRegistry,
        settings_service::SettingsService, storage::host_database,
        terminal_runtime::TerminalConsumerRegistry,
    },
    host_identity::HostIdentity,
    ssh_connection_manager::SshConnectionManager,
    target_registry::RegisteredTarget,
};

#[cfg(unix)]
use crate::local_ipc;

mod session_management;
mod listener_lifecycle;
#[cfg(unix)]
mod mobile_access;
#[cfg(all(unix, feature = "tunnel-rtc"))]
pub use mobile_access::managed::{RtcAcceptor, RtcPath, RtcPending, RtcSession};
#[cfg(unix)]
mod mobile_keyboards;

const REQUEST_CACHE_CAPACITY: usize = 256;
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const FRONTEND_ACK_TIMEOUT: Duration = Duration::from_secs(8);
const FRONTEND_WRITE_TIMEOUT: Duration = Duration::from_secs(8);
const FRONTEND_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const FRONTEND_OUTBOUND_CAPACITY: usize = 32;
const WEBSOCKET_IDLE_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(unix)]
struct AbortTaskOnDrop<T>(tokio::task::JoinHandle<T>);

#[cfg(unix)]
impl<T> Drop for AbortTaskOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Clone)]
struct AppState {
    composition: HostRuntimeComposition,
    dictate: Option<Arc<crate::dictate_host::DictateHost>>,
    host: HostDescriptor,
    identity: Arc<HostIdentity>,
    peer_credentials: Arc<dyn crate::host_identity::CredentialStore + Send + Sync>,
    targets: StationExecutionResources,
    request_cache: Arc<Mutex<RequestCache>>,
    frontends: FrontendHub,
    session_lifecycle: Arc<SessionLifecycle>,
    control_center: Arc<ControlCenterService>,
    inbox: Arc<InboxService>,
    resources: Arc<ResourceService>,
    settings: Option<Arc<SettingsService>>,
    imessage: Option<Arc<crate::host::imessage_sender::ImessageSender>>,
    connectors: Option<crate::host::message_connector::ConnectorService>,
    #[cfg(feature = "codex-control")]
    codex: Option<Arc<crate::host::codex_control::CodexControlService>>,
    sessions: SessionRegistry,
    session_monitors: SessionMonitorSupervisor,
    application_state: ApplicationStatePublisher,
    ssh_connections: SshConnectionManager,
    connected_companions: Arc<AtomicU64>,
    companion_listener_ready: bool,
    ipc_ready: Arc<std::sync::atomic::AtomicBool>,
    authentication_slots: Arc<Semaphore>,
    terminal_consumers: TerminalConsumerRegistry,
    extensions: Arc<crate::local_extensions::LocalExtensionRegistry>,
    #[cfg(unix)]
    mobile_access: Option<Arc<mobile_access::MobileAccess>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RequestCacheKey {
    principal: String,
    execution_target: String,
    request_id: String,
}

#[derive(Debug, Clone)]
struct CachedMutation {
    expected_revision: Option<u64>,
    command: ClientCommand,
    reference: Option<polar_station_session::SessionReference>,
    outcome: DispatchOutcome,
}

#[derive(Debug, Default)]
struct RequestCache {
    entries: HashMap<RequestCacheKey, Arc<RequestCacheEntry>>,
    order: VecDeque<RequestCacheKey>,
}

#[derive(Debug, Default)]
struct RequestCacheEntry {
    completed: Mutex<Option<CachedMutation>>,
}

impl RequestCache {
    fn entry(&mut self, key: RequestCacheKey) -> Arc<RequestCacheEntry> {
        if let Some(entry) = self.entries.get(&key) {
            return Arc::clone(entry);
        }

        let entry = Arc::new(RequestCacheEntry::default());
        self.order.push_back(key.clone());
        self.entries.insert(key, Arc::clone(&entry));
        entry
    }

    fn trim_completed(&mut self) {
        let mut remaining_candidates = self.order.len();
        while self.entries.len() > REQUEST_CACHE_CAPACITY && remaining_candidates > 0 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            let can_evict = self.entries.get(&oldest).is_some_and(|entry| {
                Arc::strong_count(entry) == 1 && entry.completed.try_lock().is_ok()
            });
            if can_evict {
                self.entries.remove(&oldest);
            } else {
                self.order.push_back(oldest);
            }
            remaining_candidates -= 1;
        }
    }
}

#[derive(Clone)]
struct FrontendHub {
    tab_layout: tokio::sync::watch::Sender<Option<(String, u64)>>,
    attached: Arc<tokio::sync::Notify>,
    registrations: Arc<Mutex<HashMap<String, FrontendRegistration>>>,
    pending: Arc<Mutex<HashMap<String, PendingFrontendAck>>>,
    pending_workspace_relays: Arc<Mutex<HashMap<String, PendingWorkspaceRelay>>>,
    next_id: Arc<AtomicU64>,
}

#[derive(Clone)]
struct FrontendRegistration {
    instance_id: String,
    generation: u64,
    registration_id: String,
    platform: HostPlatform,
    supported_actions: BTreeSet<FrontendActionName>,
    capabilities: BTreeSet<FrontendCapability>,
    sender: mpsc::Sender<LocalHostFrame>,
}

struct PendingFrontendAck {
    registration_id: String,
    sender: oneshot::Sender<HostResult>,
}

struct PendingWorkspaceRelay {
    registration_id: String,
    request_id: String,
    scope: polar_station_protocol::WorkspaceScopeV1,
    sender: oneshot::Sender<WorkspaceResponseEnvelopeV1>,
}

#[cfg(unix)]
mod workspace_tabs;

impl FrontendHub {
    fn new() -> Self {
        Self {
            tab_layout: tokio::sync::watch::channel(None).0,
            attached: Default::default(),
            registrations: Default::default(),
            pending: Default::default(),
            pending_workspace_relays: Default::default(),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    

    #[allow(clippy::too_many_arguments)]
    async fn register_instance(
        &self, frontend_id: String, platform: HostPlatform,
        supported_actions: Vec<FrontendActionName>, capabilities: Vec<FrontendCapability>,
        sender: mpsc::Sender<LocalHostFrame>, instance_id: String, generation: u64,
    ) -> Result<String> {
        let mut registrations = self.registrations.lock().await;
        if let Some(active) = registrations.values().next() {
            anyhow::ensure!(active.instance_id == instance_id, "client_busy: another desktop instance is connected");
            anyhow::ensure!(generation > active.generation, "stale_client_generation");
        }
        let registration_id = format!("registration-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        registrations.clear();
        registrations.insert(frontend_id, FrontendRegistration {
            instance_id, generation, registration_id: registration_id.clone(), platform,
            supported_actions: supported_actions.into_iter().collect(),
            capabilities: capabilities.into_iter().collect(), sender,
        });
        self.tab_layout.send_replace(None);
        Ok(registration_id)
    }

    async fn is_active(&self, frontend_id: &str, registration_id: &str) -> bool {
        self.registrations.lock().await.get(frontend_id)
            .is_some_and(|entry| entry.registration_id == registration_id)
    }

    /// Retires this frontend lease only when it is still the active
    /// registration. The return value is also the authority to clean up
    /// frontend-scoped domain state; a replaced socket must not clean up the
    /// replacement's principal.
    async fn unregister(&self, frontend_id: &str, registration_id: &str) -> bool {
        let mut registrations = self.registrations.lock().await;
        if registrations
            .get(frontend_id)
            .is_some_and(|entry| entry.registration_id == registration_id)
        {
            registrations.remove(frontend_id);
            self.tab_layout.send_replace(None);
            return true;
        }
        false
    }

    async fn dispatch(
        &self,
        platform: HostPlatform,
        execution_target: ExecutionTarget,
        revision: u64,
        action: FrontendCommand,
        attach_plan: Option<polar_station_protocol::TmuxAttachPlan>,
        snapshot: Option<MobileTmuxSnapshot>,
    ) -> HostResult {
        let registration = {
            let registrations = self.registrations.lock().await;
            registrations
                .values()
                .find(|registration| {
                    registration.platform == platform
                        && registration
                            .supported_actions
                            .contains(&action.action_name())
                        && (!matches!(action, FrontendCommand::Refresh)
                            || registration
                                .capabilities
                                .contains(&FrontendCapability::RefreshSnapshotV1))
                })
                .cloned()
        };
        let Some(registration) = registration else {
            return protocol_failure(
                "frontend_unavailable",
                "no registered desktop frontend supports this action",
                true,
            );
        };

        let dispatch_id = format!("dispatch-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(
            dispatch_id.clone(),
            PendingFrontendAck {
                registration_id: registration.registration_id.clone(),
                sender,
            },
        );

        let frame = LocalHostFrame::FrontendExecute {
            dispatch_id: dispatch_id.clone(),
            execution_target,
            revision,
            action,
            attach_plan,
            snapshot,
        };
        let deadline = tokio::time::Instant::now() + FRONTEND_ACK_TIMEOUT;
        match registration.sender.try_send(frame) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.pending.lock().await.remove(&dispatch_id);
                return protocol_failure(
                    "frontend_unavailable",
                    "the registered desktop frontend disconnected",
                    true,
                );
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.pending.lock().await.remove(&dispatch_id);
                return protocol_failure(
                    "frontend_backpressure",
                    "the desktop frontend queue is full",
                    true,
                );
            }
        }

        let result = match tokio::time::timeout_at(deadline, receiver).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => protocol_failure(
                "frontend_unavailable",
                "the registered desktop frontend disconnected",
                true,
            ),
            Err(_) => protocol_failure(
                "frontend_timeout",
                "the desktop frontend did not acknowledge the action",
                true,
            ),
        };
        // A successful acknowledgement removes itself in `complete`. Remove
        // again here so timeout and disconnect paths cannot retain stale
        // dispatch state.
        self.pending.lock().await.remove(&dispatch_id);
        result
    }

    async fn complete(&self, registration_id: &str, dispatch_id: &str, result: HostResult) -> bool {
        if !self.registrations.lock().await.values().any(|entry| entry.registration_id == registration_id) { return false; }
        let mut pending = self.pending.lock().await;
        let matches_registration = pending
            .get(dispatch_id)
            .is_some_and(|entry| entry.registration_id == registration_id);
        if !matches_registration {
            return false;
        }
        let Some(pending) = pending.remove(dispatch_id) else {
            return false;
        };
        pending.sender.send(result).is_ok()
    }

    async fn relay_workspace(
        &self,
        platform: HostPlatform,
        request: WorkspaceRequestEnvelopeV1,
    ) -> WorkspaceResponseEnvelopeV1 {
        let registration = {
            let registrations = self.registrations.lock().await;
            registrations
                .values()
                .find(|registration| {
                    registration.platform == platform
                        && registration
                            .capabilities
                            .contains(&FrontendCapability::WorkspaceRelayV1)
                })
                .cloned()
        };
        let Some(registration) = registration else {
            return workspace_relay_error(
                &request,
                "desktop_workspace_unavailable",
                "the native desktop Workspace owner is offline",
                true,
            );
        };

        let dispatch_id = format!(
            "workspace-dispatch-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let (sender, receiver) = oneshot::channel();
        self.pending_workspace_relays.lock().await.insert(
            dispatch_id.clone(),
            PendingWorkspaceRelay {
                registration_id: registration.registration_id.clone(),
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                sender,
            },
        );
        let frame = LocalHostFrame::WorkspaceRelay {
            dispatch_id: dispatch_id.clone(),
            request: request.clone(),
        };
        let deadline = tokio::time::Instant::now() + FRONTEND_ACK_TIMEOUT;
        match registration.sender.try_send(frame) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.pending_workspace_relays
                    .lock()
                    .await
                    .remove(&dispatch_id);
                return workspace_relay_error(
                    &request,
                    "desktop_workspace_unavailable",
                    "the native desktop Workspace owner disconnected",
                    true,
                );
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.pending_workspace_relays
                    .lock()
                    .await
                    .remove(&dispatch_id);
                return workspace_relay_error(
                    &request,
                    "desktop_workspace_backpressure",
                    "the native desktop Workspace owner queue is full",
                    true,
                );
            }
        }

        let response = match tokio::time::timeout_at(deadline, receiver).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => workspace_relay_error(
                &request,
                "desktop_workspace_unavailable",
                "the native desktop Workspace owner disconnected",
                true,
            ),
            Err(_) => workspace_relay_error(
                &request,
                "desktop_workspace_timeout",
                "the native desktop Workspace owner did not respond",
                true,
            ),
        };
        self.pending_workspace_relays
            .lock()
            .await
            .remove(&dispatch_id);
        response
    }

    async fn complete_workspace_relay(
        &self,
        registration_id: &str,
        dispatch_id: &str,
        response: WorkspaceResponseEnvelopeV1,
    ) -> bool {
        if !self.registrations.lock().await.values().any(|entry| entry.registration_id == registration_id) { return false; }
        let mut pending = self.pending_workspace_relays.lock().await;
        let matches_request = pending.get(dispatch_id).is_some_and(|entry| {
            entry.registration_id == registration_id
                && entry.request_id == response.request_id
                && entry.scope == response.scope
        });
        if !matches_request {
            return false;
        }
        let Some(pending) = pending.remove(dispatch_id) else {
            return false;
        };
        pending.sender.send(response).is_ok()
    }
}

fn workspace_relay_error(
    request: &WorkspaceRequestEnvelopeV1,
    code: &str,
    message: &str,
    retryable: bool,
) -> WorkspaceResponseEnvelopeV1 {
    WorkspaceResponseEnvelopeV1 {
        protocol_version: PROTOCOL_VERSION,
        api: WorkspaceApiV1::WorkspaceV1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        revision: 0,
        result: WorkspaceResultV1::Error {
            error: ProtocolError::new(code, message, retryable),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRuntimeComposition {
    StandalonePolarStation,
    EmbeddedPolar,
}

impl HostRuntimeComposition {
    fn descriptor(self) -> polar_station_settings::StationBackendCompositionV1 {
        use polar_station_settings::StationBackendCompositionV1 as Composition;
        match self {
            Self::StandalonePolarStation => Composition::Compact,
            Self::EmbeddedPolar => Composition::Full,
        }
    }
}

pub use polar_station_runtime::StationExecutionResources;

#[derive(Debug, Clone)]
pub struct HostRuntimeConfig {
    pub composition: HostRuntimeComposition,
    pub execution: StationExecutionResources,
    pub companion_listen: SocketAddr,
    pub ipc_socket: Option<PathBuf>,
    pub runtime_data_root: Option<PathBuf>,
    pub advertise: bool,
    pub parent_lease_stdin: bool,
}

impl HostRuntimeConfig {
    pub fn validate(&self) -> Result<()> {
        if self.composition == HostRuntimeComposition::EmbeddedPolar && self.parent_lease_stdin {
            anyhow::bail!("an embedded Polar Station Host cannot lease polar's stdin");
        }
        Ok(())
    }
}

pub async fn run_config(config: HostRuntimeConfig) -> Result<()> {
    run_config_with_extensions(config, crate::local_extensions::LocalExtensionRegistry::default()).await
}

/// Explicit composition hook. The default Host owns no Polar provider or SDK.
pub async fn run_config_with_extensions(
    config: HostRuntimeConfig, extensions: crate::local_extensions::LocalExtensionRegistry,
) -> Result<()> {
    run_config_with_extensions_until(config, extensions, std::future::pending()).await
}

/// The embedding owner requests shutdown; Host still drains its own IPC,
/// terminals, resources and SSH managers before the Kernel is torn down.
pub async fn run_config_with_extensions_until<S>(
    config: HostRuntimeConfig,
    extensions: crate::local_extensions::LocalExtensionRegistry,
    shutdown: S,
) -> Result<()>
where
    S: std::future::Future<Output = ()> + Send,
{
    run_config_with_session_runtime_until(config, extensions, None, shutdown).await
}

/// Full Polar mounts the same Host-owned catalog and input operations in its SDK.
pub async fn run_config_with_session_runtime_until<S>(
    config: HostRuntimeConfig,
    extensions: crate::local_extensions::LocalExtensionRegistry,
    sessions: Option<Arc<polar_station_session::SessionRuntime>>,
    shutdown: S,
) -> Result<()>
where
    S: std::future::Future<Output = ()> + Send,
{
    run_config_with_services_until(config, extensions, HostServices { sessions, ..Default::default() }, shutdown).await
}

#[derive(Default)]
pub struct HostServices {
    #[cfg(all(unix, feature = "tunnel-rtc"))]
    pub rtc_ready: Option<tokio::sync::oneshot::Sender<RtcAcceptor>>,
    pub sessions: Option<Arc<polar_station_session::SessionRuntime>>,
    pub dictate: Option<Arc<polar_dictate::runtime::DictateRuntime>>,
    pub dictate_resources: Option<crate::dictate_host::DictateResources>,
}

pub async fn run_config_with_services_until<S>(
    config: HostRuntimeConfig,
    extensions: crate::local_extensions::LocalExtensionRegistry,
    services: HostServices,
    shutdown: S,
) -> Result<()> where S: std::future::Future<Output=()> + Send {
    tokio::pin!(shutdown);
    config.validate()?;
    let session_runtime = services.sessions;
    let HostRuntimeConfig {
        composition,
        execution: targets,
        companion_listen: listen,
        ipc_socket,
        runtime_data_root,
        advertise,
        parent_lease_stdin,
    } = config;
    let managed = composition == HostRuntimeComposition::StandalonePolarStation
        && !parent_lease_stdin && ipc_socket.is_none()
        && env::var_os("POLAR_STATION_MANAGED_HOST").as_deref() == Some(std::ffi::OsStr::new("1"));
    let lifetime = if managed {
        let service = polar_station_settings::host_lifetime::HostLifetime::local()?;
        if !crate::desktop_lifetime::admit(&service).await? { return Ok(()); }
        Some(service)
    } else { None };
    info!(?composition, "starting Polar Station Host runtime");
    #[cfg(unix)]
    let socket_path = match ipc_socket {
        Some(path) => path,
        None => local_ipc::default_socket_path()?,
    };
    #[cfg(unix)]
    let instance_lock = match local_ipc::acquire_host_instance_lock(&socket_path) {
        Ok(lock) => lock,
        Err(error) if parent_lease_stdin => {
            // An independent login service keeps owning the runtime. The desktop
            // helper retains only its parent's lease; closing that UI cannot stop
            // the registered Host or create a competing server/database owner.
            verify_existing_host(&socket_path)
                .await
                .with_context(|| error.to_string())?;
            return tokio::select! {
                result = async { wait_for_parent_lease_eof(&mut tokio::io::stdin()).await } =>
                    result.context("desktop parent lease failed"),
                _ = &mut shutdown => Ok(()),
            };
        }
        Err(error) => return Err(error),
    };

    #[cfg(not(unix))]
    let _ = ipc_socket;

    let _managed_owner = lifetime.as_ref().map(|service| service.mark_managed()).transpose()?;

    // IPC/data isolation alone does not isolate the SSH masters and their
    // ownership receipts. Reuse the existing private file-lock primitive so
    // another Host cannot unlink this namespace's live control sockets.
    let ssh_runtime_root = targets.ssh_runtime_root();
    #[cfg(unix)]
    let _ssh_runtime_owner =
        local_ipc::acquire_host_instance_lock(&ssh_runtime_root.join("owner")).context(
            "SSH runtime namespace already owned; isolate XDG_RUNTIME_DIR for a separate Host",
        )?;

    if advertise && listen.ip().is_loopback() {
        anyhow::bail!("mDNS advertisement requires a non-loopback Host listener");
    }
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("failed to bind Polar Station Host at {listen}"))?;
    let bound_address = listener
        .local_addr()
        .context("failed to read Polar Station Host listener address")?;

    tracing::info!(target: "polar_station_operation", component="Host", event="host_initialization_started");
    let identity = Arc::new(HostIdentity::load_platform_isolated()?);
    tracing::info!(target: "polar_station_operation", component="Host", event="host_identity_loaded");
    tracing::info!(target: "polar_station_operation", component="Host", event="host_targets_loaded");
    let database = host_database(runtime_data_root, identity.host_id())?;
    // Only the composition root supplies the principal. Embedded runtimes
    // without an owner do not gain access to another backend's saved services.
    let standalone_owner = format!("os-user:{}", crate::local_ipc::effective_uid());
    let owner = match composition {
        HostRuntimeComposition::StandalonePolarStation => Some(standalone_owner.clone()),
        HostRuntimeComposition::EmbeddedPolar => services.dictate_resources.as_ref().map(|r| r.owner.clone()),
    };
    let mut service_settings = database.settings();
    if let Some(owner) = owner {
        service_settings = service_settings.with_service_scope(polar_station_settings::ai_services::ServiceScope {
            host_id: identity.host_id().to_owned(), composition: composition.descriptor(), owner,
        });
    }
    let dictate = if let Some(runtime) = services.dictate {
        Some(Arc::new(crate::dictate_host::DictateHost::embedded(runtime)))
    } else if let Some(resources) = services.dictate_resources {
        Some(Arc::new(crate::dictate_host::DictateHost::from_resources(database.dictate_path(), service_settings.clone(), resources).await?))
    } else if composition == HostRuntimeComposition::StandalonePolarStation {
        let home = crate::host::codex_config::default_codex_config_path().map_err(anyhow::Error::msg)?.parent()
            .context("Codex home unavailable")?.to_owned();
        match crate::dictate_host::DictateHost::standalone(database.dictate_path(),service_settings.clone(),home,
            standalone_owner).await {
            Ok(service) => Some(Arc::new(service)),
            Err(_) => { tracing::error!("Voice initialization failed; other Host services remain available"); None }
        }
    } else { None };
    tracing::info!(target: "polar_station_operation", component="Host", event="host_database_opened");
    let ssh_connections = targets.ssh().clone();
    ensure_configured_ssh_supervisors(&targets, &ssh_connections);
    #[cfg(unix)]
    let mut extensions = extensions;
    #[cfg(unix)]
    let polar_gateway = crate::polar_gateway::install(&mut extensions, &targets, &ssh_connections)?;
    let frontends = FrontendHub::new();
    #[cfg(unix)]
    extensions.register(Arc::new(workspace_tabs::LayoutChanges(frontends.clone())))?;
    let application_state = ApplicationStatePublisher::new();
    let sessions = SessionRegistry::with_epoch_summary_provider_and_events(
        format!("host-epoch-{}", random_uuid_v4()),
        None,
        Some(application_state.clone()),
    )
    .context("failed to initialize the Session runtime registry")?;
    tracing::info!(target: "polar_station_operation", component="Host", event="host_sessions_load_begin");
    let session_lifecycle = Arc::new(
        SessionLifecycle::open(database.sessions())
            .context("failed to load Polar Station Session state")?,
    );
    tracing::info!(target: "polar_station_operation", component="Host", event="host_sessions_loaded");
    let host = host_descriptor(&identity, &targets);
    let resource_targets = targets
        .descriptors()
        .into_iter()
        .map(|target| {
            let kind = if target.kind == polar_station_protocol::ExecutionTargetKind::Ssh {
                polar_station_resources::ResourceTargetKind::Ssh
            } else {
                polar_station_resources::ResourceTargetKind::Local
            };
            (target.id.as_str().to_owned(), kind)
        })
        .collect();
    tracing::info!(target: "polar_station_operation", component="Host", event="host_resources_open_begin");
    let resources = Arc::new(
        ResourceService::open_with_stores(
            &database,
            resource_targets,
            targets.clone(),
            ssh_connections.clone(),
            application_state.clone(),
        )
        .await
        .map_err(anyhow::Error::msg)?,
    );
    tracing::info!(target: "polar_station_operation", component="Host", event="host_resources_opened");
    let control_center = Arc::new(
        ControlCenterService::new_with_runtime_ports_events_and_targets(
            session_lifecycle.clone(),
            Arc::new(
                TargetRegistrySessionFactProvider::new(targets.clone(), ssh_connections.clone())
                    .with_host_name(host.host_name.clone())
                    .with_lifecycle(session_lifecycle.clone()),
            ),
            application_state.clone(),
            targets.clone(),
            ssh_connections.clone(),
            sessions.clone(),
        ),
    );
    #[cfg(unix)]
    control_center.configure_tool_setup_socket(&socket_path);
    control_center.attach_connection_dependencies(resources.clone(), database.settings(), polar_gateway.clone());
    let session_monitors =
        SessionMonitorSupervisor::default().with_lifecycle(session_lifecycle.clone());
    tracing::info!(target: "polar_station_operation", component="Host", event="host_settings_open_begin");
    let settings = Arc::new(
        SettingsService::open(
            service_settings,
            sessions.clone(),
            application_state.clone(),
        )
        .await
        .context("failed to load Polar Station Settings")?,
    );
    tracing::info!(target: "polar_station_operation", component="Host", event="host_settings_opened");
    let codex_ledger = database.notifications()?;
    tracing::info!(target: "polar_station_operation", component="Host", event="host_ledger_recovered");
    let connectors = crate::host::message_connector::ConnectorService::new(
        identity.host_id().to_owned(),
        database.settings(),
        codex_ledger.clone(),
        application_state.clone(),
    );
    #[cfg(feature = "codex-control")]
    let codex = crate::host::codex_control::CodexControlService::open(
        identity.host_id().to_owned(),
        database.settings(),
        codex_ledger.clone(),
        application_state.clone(),
        sessions.clone(),
        Some(crate::host::ssh_socket_forward::CodexNetwork {
            targets: targets.clone(),
            ssh: ssh_connections.clone(),
        }),
        Arc::new(crate::host_identity::PlatformCredentialStore),
    )
    .map_err(anyhow::Error::msg)?;
    #[cfg(feature = "codex-control")]
    {
        codex.attach_session_lifecycle(session_lifecycle.clone());
        codex.attach_columbus().await;
        assert!(control_center.codex.set(codex.clone()).is_ok());
    }
    #[cfg(feature = "telegram-channel")]
    let telegram = crate::host::codex_telegram_runtime::TelegramRuntime::start(
        codex.clone(),
        Arc::new(crate::host_identity::PlatformCredentialStore),
    );
    let imessage = Arc::new(
        crate::host::imessage_sender::ImessageSender::new(
            identity.host_id().to_owned(),
            database.settings(),
            codex_ledger.clone(),
            Arc::new(crate::host::imessage_sender::SystemMessagesPlatform),
            Arc::new(crate::host_identity::PlatformCredentialStore),
        )
        .with_events(application_state.clone()),
    );
    let inbox = Arc::new(
        InboxService::open(
            database.inbox()
                .context("failed to open Polar Station Inbox store")?,
            sessions.clone(),
            application_state.clone(),
        )
        .map_err(anyhow::Error::msg)
        .context("failed to load Polar Station Inbox")?
        .with_session_catalog(session_lifecycle.clone(), targets.clone()),
    );
    #[cfg(feature = "codex-control")]
    inbox.attach_codex(codex.clone());
    #[cfg(feature = "codex-control")]
    let imessage_delivery = crate::host::codex_imessage_runtime::ImessageRuntime::start(
        codex.clone(),
        imessage.clone(),
        Arc::new(crate::host_identity::PlatformCredentialStore),
    );
    #[cfg(feature = "codex-control")]
    let connector_monitor = crate::host::connector_monitor::ConnectorMonitor::start(codex.clone());
    tracing::info!(target: "polar_station_operation", component="Host", event="host_services_ready");
    #[cfg(unix)]
    let (mobile_access, mobile_listener) = if advertise {
        match mobile_access::MobileAccess::open(bound_address.ip(), database.mobile(), &host).await {
            Ok((access, listener)) => (Some(access), Some(listener)),
            Err(error) => {
                warn!(%error, "Station mobile listener unavailable");
                (None, None)
            }
        }
    } else {
        (None, None)
    };
    let state = Arc::new(AppState {
        composition,
        dictate,
        host,
        identity,
        peer_credentials: Arc::new(crate::host_identity::PlatformCredentialStore),
        targets,
        request_cache: Default::default(),
        frontends,
        session_lifecycle,
        control_center,
        inbox,
        resources,
        settings: Some(settings),
        imessage: Some(imessage),
        connectors: Some(connectors),
        #[cfg(feature = "codex-control")]
        codex: Some(codex),
        sessions,
        session_monitors,
        application_state,
        ssh_connections,
        connected_companions: Arc::new(AtomicU64::new(0)),
        companion_listener_ready: companion_listener_ready(bound_address),
        ipc_ready: Arc::default(),
        authentication_slots: Arc::new(Semaphore::new(16)),
        terminal_consumers: TerminalConsumerRegistry::default(),
        extensions: Arc::new(extensions),
        #[cfg(unix)]
        mobile_access: mobile_access.clone(),
    });
    #[cfg(unix)]
    let _mobile_listener = mobile_access.zip(mobile_listener).map(|(access, listener)| {
        AbortTaskOnDrop(tokio::spawn(async move { access.serve(listener).await }))
    });
    #[cfg(unix)]
    if let Some(access) = &state.mobile_access {
        access.attach(Arc::downgrade(&state));
        #[cfg(feature = "tunnel-rtc")]
        if let Some(ready) = services.rtc_ready {
            let _ = ready.send(RtcAcceptor::new(access));
        }
    }
    let _session_backend = session_management::mount(&state, session_runtime.as_ref())?;

    #[cfg(unix)]
    let ipc_listener = local_ipc::bind(&socket_path)?;
    let session_runtime = start_session_runtime(state.clone());

    #[cfg(unix)]
    let (ipc_stop, mut ipc_task) = {
        tracing::info!(target: "polar_station_operation", component="Host", event="ipc_listening");
        let ipc_state = state.clone();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let readiness = listener_lifecycle::ListenerReadiness::new(state.ipc_ready.clone());
        let task = tokio::spawn(async move {
            let _readiness = readiness;
            let result = run_local_listener(ipc_listener, ipc_state, stopped).await;
            if let Err(error) = &result {
                tracing::error!(error = %format!("{error:#}"), "Polar Station local IPC listener stopped");
            }
            result
        });
        info!(path = %socket_path.display(), "Polar Tmux local IPC listening");
        (stop, task)
    };

    #[cfg(not(unix))]
    let _ = ipc_socket;

    #[cfg(unix)]
    let transfers = state.resources.start_transfer_recovery({
        #[cfg(feature="codex-control")]
        {state.codex.clone()}
        #[cfg(not(feature="codex-control"))]
        {None}
    });
    let resource_recovery = state.resources.start_background_recovery();
    let channel_retention = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tick.tick().await;
            tracing::info!(target: "polar_station_operation", component="Maintenance", event="channel_retention_execute");
            let ledger = codex_ledger.clone();
            match tokio::task::spawn_blocking(move || {
                ledger.expire_transient_text(crate::host::imessage_sender::now_ms())
            })
            .await
            {
                Ok(Ok(())) => {}
                _ => warn!("channel ledger retention failed"),
            }
        }
    });

    let _advertisement = if advertise {
        Some(DiscoveryAdvertisement::advertise(
            state.identity.host_id(),
            bound_address.port(),
        )?)
    } else {
        None
    };

    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/host", get(get_host))
        .route("/v1/ws", get(websocket_upgrade))
        .with_state(state.clone());
    info!(listen = %bound_address, authenticated = true, "Polar Station Host listening");
    let serve = async {
        if parent_lease_stdin {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let mut stdin = tokio::io::stdin();
                    if let Err(error) = wait_for_parent_lease_eof(&mut stdin).await {
                        warn!(
                            %error,
                            "Polar Station Host parent lease failed"
                        );
                    }
                })
                .await
        } else {
            axum::serve(listener, app).await
        }
    };
    #[cfg(unix)]
    let mut ipc_finished = None;
    let serve_result = if composition == HostRuntimeComposition::StandalonePolarStation {
        tokio::select! {
            result = serve => result,
            result = async {
                #[cfg(unix)] { (&mut ipc_task).await }
                #[cfg(not(unix))] { std::future::pending::<Result<Result<()>, tokio::task::JoinError>>().await }
            } => {
                tracing::error!(error = ?result, "Critical Station IPC task exited");
                #[cfg(unix)] { ipc_finished = Some(result); }
                Err(std::io::Error::other("critical Station IPC task exited"))
            },
            result = wait_for_host_shutdown_signal() => result,
            result = crate::desktop_lifetime::end(lifetime, &state.frontends.attached) => result,
            _ = &mut shutdown => Ok(()),
        }
    } else {
        tokio::select! {
            result = serve => result,
            result = async {
                #[cfg(unix)] { (&mut ipc_task).await }
                #[cfg(not(unix))] { std::future::pending::<Result<Result<()>, tokio::task::JoinError>>().await }
            } => {
                tracing::error!(error = ?result, "Critical Station IPC task exited");
                #[cfg(unix)] { ipc_finished = Some(result); }
                Err(std::io::Error::other("critical Station IPC task exited"))
            },
            _ = &mut shutdown => Ok(()),
        }
    };
    state.ipc_ready.store(false, Ordering::Release);
    tracing::info!(target: "polar_station_operation", component="Host", event="host_shutdown_requested");
    #[cfg(unix)]
    let ipc_result = {
        state.terminal_consumers.lifetimes.close();
        let _ = ipc_stop.send(());
        match ipc_finished { Some(result) => result, None => ipc_task.await }.context("local IPC owner failed")
    };
    let terminal_cleanup = state
        .terminal_consumers
        .lifetimes
        .drain(Duration::from_secs(5))
        .await;
    #[cfg(unix)]
    if let Some(task)=transfers { task.abort(); }
    state.resources.shutdown().await;
    if let Some(resource_recovery) = resource_recovery {
        let _ = resource_recovery.await;
    }
    session_runtime.abort();
    channel_retention.abort();
    let _ = session_runtime.await;
    let _ = channel_retention.await;
    tracing::info!(target: "polar_station_operation", component="Host", event="host_channel_workers_stopping");
    #[cfg(feature = "codex-control")]
    {
        if let Some(store) = state.codex.as_ref().and_then(|service| service.columbus.get()) {
            if let Err(error) = store.drain_capture().await {
                tracing::warn!(%error, "Columbus capture drain incomplete");
            }
        }
        connector_monitor.shutdown().await;
        imessage_delivery.shutdown().await;
    }
    #[cfg(feature = "telegram-channel")]
    telegram.shutdown().await;
    tracing::info!(target: "polar_station_operation", component="Host", event="host_channel_workers_stopped");
    state.session_monitors.shutdown().await;
    #[cfg(unix)]
    if let Some(gateway) = &polar_gateway { gateway.shutdown().await; }
    state.ssh_connections.shutdown().await;
    if terminal_cleanup.is_err() {
        tracing::error!(target: "polar_station_operation", component="Host", event="host_shutdown_failed", reason="terminal_cleanup_incomplete");
    }
    terminal_cleanup?;
    #[cfg(unix)]
    ipc_result??;
    tracing::info!(target: "polar_station_operation", component="Host", event="host_shutdown_complete");
    #[cfg(unix)]
    drop(instance_lock);
    serve_result?;
    Ok(())
}

fn start_session_runtime(state: Arc<AppState>) -> tokio::task::JoinHandle<()> {
    use crate::host::session_lifecycle::runtime::{self, RefreshRuntime};
    runtime::start(Arc::new(RefreshRuntime {
        targets: state.targets.clone(),
        session_lifecycle: state.session_lifecycle.clone(),
        ssh_connections: state.ssh_connections.clone(),
        sessions: state.sessions.clone(),
        session_monitors: state.session_monitors.clone(),
        control_center: state.control_center.clone(),
    }))
}

fn ensure_configured_ssh_supervisors(
    targets: &StationExecutionResources,
    ssh_connections: &SshConnectionManager,
) {
    for target in targets.ssh_targets().into_iter().filter(|target| target.auto_connect) {
        if let Err(error) = target.ensure_supervisor(ssh_connections) {
            warn!(
                execution_target_id = %target.target_id,
                %error,
                "configured SSH supervisor could not be armed at Host startup"
            );
        }
    }
}

#[cfg(unix)]
async fn verify_existing_host(socket_path: &std::path::Path) -> Result<()> {
    use polar_local_access_contract::{LocalExtensionRequestV1, LocalExtensionResultV1};
    local_ipc::verify_server_socket(socket_path)?;
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = tokio::net::UnixStream::connect(socket_path).await?;
        local_ipc::verify_peer(&stream)?;
        local_ipc::write_json_frame(&mut stream, &LocalClientFrame::ExtensionRequest {
            request: LocalExtensionRequestV1 { extension: "polar.station.health".into(), version: 1,
                request_id: random_uuid_v4(), timeout_ms: 5000, payload: serde_json::json!({}) },
        }).await?;
        let response: LocalHostFrame = local_ipc::read_json_frame(&mut stream).await?.context("Host closed readiness probe")?;
        anyhow::ensure!(matches!(response, LocalHostFrame::ExtensionResponse { response } if
            matches!(&response.result, LocalExtensionResultV1::Success { payload } if payload["desktop_version"] == polar_station_protocol::DESKTOP_CONTROL_CONTRACT_VERSION)), "Host readiness contract mismatch");
        Ok::<(), anyhow::Error>(())
    }).await.context("existing Host readiness probe timed out")?

}

async fn wait_for_host_shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            _ = terminate.recv() => Ok(()),
            result = tokio::signal::ctrl_c() => result,
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

async fn wait_for_parent_lease_eof<R>(reader: &mut R) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
{
    let mut buffer = [0_u8; 64];
    loop {
        if reader.read(&mut buffer).await? == 0 {
            return Ok(());
        }
    }
}

async fn health(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    if state.ipc_ready.load(Ordering::Acquire) {
        (axum::http::StatusCode::OK, "ok")
    } else {
        (axum::http::StatusCode::SERVICE_UNAVAILABLE, "local IPC unavailable")
    }
}

async fn get_host(State(state): State<Arc<AppState>>) -> Json<HostDescriptor> {
    Json(state.host.clone())
}

async fn websocket_upgrade(
    State(state): State<Arc<AppState>>,
    upgrade: WebSocketUpgrade,
) -> impl IntoResponse {
    upgrade
        .max_message_size(polar_station_protocol::MAX_APPLICATION_PAYLOAD_BYTES + 128)
        .max_frame_size(polar_station_protocol::MAX_APPLICATION_PAYLOAD_BYTES + 128)
        .on_upgrade(move |socket| websocket_pair_and_serve(socket, state))
}

async fn websocket_pair_and_serve(mut socket: WebSocket, state: Arc<AppState>) {
    let Ok(authentication_slot) = state.authentication_slots.clone().try_acquire_owned() else {
        send_pairing_error(
            &mut socket,
            "host_busy",
            "the Host is handling too many authentication attempts",
            true,
        )
        .await;
        return;
    };

    let pairing =
        match tokio::time::timeout(AUTH_TIMEOUT, pair_connection(&mut socket, &state)).await {
            Ok(Ok(pairing)) => pairing,
            Ok(Err(error)) => {
                warn!(%error, "Companion pairing rejected");
                send_pairing_error(
                    &mut socket,
                    "unauthorized",
                    "Companion authentication failed",
                    false,
                )
                .await;
                tokio::time::sleep(Duration::from_millis(400)).await;
                return;
            }
            Err(_) => {
                send_pairing_error(
                    &mut socket,
                    "authentication_timeout",
                    "Companion authentication timed out",
                    true,
                )
                .await;
                return;
            }
        };

    drop(authentication_slot);
    let companion = pairing.policy == ClientPolicy::Mobile;
    if companion {
        state.connected_companions.fetch_add(1, Ordering::AcqRel);
    }
    encrypted_websocket_loop(socket, state.clone(), pairing).await;
    if companion {
        state.connected_companions.fetch_sub(1, Ordering::AcqRel);
    }
}

struct AuthenticatedPairing {
    principal: String,
    policy: ClientPolicy,
    reader: EncryptedFrameReader,
    writer: EncryptedFrameWriter,
}

async fn pair_connection(socket: &mut WebSocket, state: &AppState) -> Result<AuthenticatedPairing> {
    let hello = receive_pairing_client_message(socket).await?;
    let (protocol_version, host_id, device_id, client_nonce, principal, policy, auth_key) =
        match hello {
            PairingClientMessage::ClientHello {
                protocol_version,
                host_id,
                device_id,
                client_nonce,
            } => {
                let principal = format!("mobile:{device_id}");
                (
                    protocol_version,
                    host_id,
                    device_id,
                    client_nonce,
                    principal,
                    ClientPolicy::Mobile,
                    zeroize::Zeroizing::new(*state.identity.root_secret()),
                )
            }
            PairingClientMessage::HostPeerHello {
                protocol_version,
                host_id,
                source_host_id,
                scope,
                client_nonce,
            } => {
                #[cfg(feature = "codex-control")]
                let execution_available = state.codex.is_some();
                #[cfg(not(feature = "codex-control"))]
                let execution_available = false;
                anyhow::ensure!(
                    scope == polar_station_protocol::HostPeerScopeV1::NotificationSender
                        || execution_available,
                    "peer capability unavailable"
                );
                let credentials = state.peer_credentials.clone();
                let source = source_host_id.clone();
                let auth_key = tokio::task::spawn_blocking(move || {
                    crate::host_identity::load_peer_key(credentials.as_ref(), &source, scope)
                })
                .await??;
                let device_id = format!("peer:{}", scope.credential_account(&source_host_id)?);
                (
                    protocol_version,
                    host_id,
                    device_id,
                    client_nonce,
                    source_host_id,
                    match scope {
                        polar_station_protocol::HostPeerScopeV1::NotificationSender => {
                            ClientPolicy::NotificationSender
                        }
                        polar_station_protocol::HostPeerScopeV1::ExecutionController => {
                            ClientPolicy::ExecutionController
                        }
                    },
                    auth_key,
                )
            }
            _ => anyhow::bail!("first pairing message must be a hello"),
        };
    hello_validation(&host_id, state.identity.host_id(), protocol_version)?;

    let transcript = PairingTranscript {
        protocol_version,
        host_id: host_id.clone(),
        device_id: device_id.clone(),
        challenge_id: random_uuid_v4(),
        client_nonce_base64: client_nonce,
        server_nonce_base64: random_nonce_base64(),
    };
    transcript
        .validate()
        .context("invalid pairing transcript")?;
    let challenge_proof = production_pairing_proof_base64(
        &auth_key,
        &transcript,
        PairingProofDirection::HostChallenge,
    )
    .context("failed to produce Host challenge proof")?;
    let expires_unix_seconds = unix_seconds() + AUTH_TIMEOUT.as_secs() as i64;
    send_pairing_host_message(
        socket,
        &PairingHostMessage::HostChallenge {
            challenge_id: transcript.challenge_id.clone(),
            host_id: host_id.clone(),
            server_nonce: transcript.server_nonce_base64.clone(),
            expires_unix_seconds,
            host_proof: challenge_proof,
        },
    )
    .await?;

    let proof_message = receive_pairing_client_message(socket).await?;
    let PairingClientMessage::ClientProof {
        challenge_id,
        proof,
    } = proof_message
    else {
        anyhow::bail!("second pairing message must be client_proof");
    };
    if challenge_id != transcript.challenge_id || unix_seconds() > expires_unix_seconds {
        anyhow::bail!("pairing challenge is stale or does not match");
    }
    let proof = STANDARD
        .decode(proof)
        .context("client proof is not base64")?;
    verify_production_pairing_proof(
        &auth_key,
        &transcript,
        PairingProofDirection::ClientProof,
        &proof,
    )
    .context("client proof is invalid")?;

    let session_id = random_uuid_v4();
    let accepted_proof = production_pairing_proof_base64(
        &auth_key,
        &transcript,
        PairingProofDirection::HostAccepted,
    )
    .context("failed to produce Host accepted proof")?;
    send_pairing_host_message(
        socket,
        &PairingHostMessage::HostAccepted {
            session_id,
            host_proof: accepted_proof,
        },
    )
    .await?;

    let keys = derive_production_session_keys(&auth_key, &transcript)
        .context("failed to derive Companion session keys")?;
    Ok(AuthenticatedPairing {
        principal,
        policy,
        reader: EncryptedFrameReader::new(*keys.client_to_host(), FrameDirection::ClientToHost),
        writer: EncryptedFrameWriter::new(*keys.host_to_client(), FrameDirection::HostToClient),
    })
}

async fn encrypted_websocket_loop(
    mut socket: WebSocket,
    state: Arc<AppState>,
    mut pairing: AuthenticatedPairing,
) {
    let mut domain_events = state.application_state.subscribe();
    let mut connector_subscription = false;
    #[cfg(feature = "codex-control")]
    let mut changes = state.codex.as_ref().map(|s| s.subscribe_conversation_changes());
    #[cfg(not(feature = "codex-control"))]
    let mut changes: Option<tokio::sync::broadcast::Receiver<(String, String)>> = None;
    let mut watched = std::collections::BTreeSet::new();
    loop {
        let received = tokio::select! {
            changed = async {
                match &mut changes {
                    Some(changes) => changes.recv().await,
                    None => std::future::pending().await,
                }
            }, if !watched.is_empty() => {
                let Ok(key) = changed else { return };
                if watched.remove(&key) {
                    let (endpoint_id, thread_id) = key;
                    let event = polar_station_protocol::CodexPeerEvent::ConversationChanged { endpoint_id, thread_id };
                    let Ok(payload) = serde_json::to_vec(&event) else { return };
                    let Ok(frame) = pairing.writer.seal(&payload) else { return };
                    if socket.send(Message::Binary(frame)).await.is_err() { return; }
                }
                continue;
            }
            event = domain_events.recv(), if pairing.policy == ClientPolicy::ExecutionController || connector_subscription => {
                let Ok(event) = event else {
                    // The projection publisher shut down.
                    return;
                };
                let permitted = match &event {
                    LocalHostFrame::ApplicationStateChanged{api:ApplicationStateApiV1::CodexV1,..}=>pairing.policy==ClientPolicy::ExecutionController,
                    LocalHostFrame::ApplicationStateChanged{api:ApplicationStateApiV1::NotificationV1,..}=>connector_subscription,
                    _=>false,
                };
                if permitted {
                    let Ok(payload) = serde_json::to_vec(&event) else { return };
                    let Ok(frame) = pairing.writer.seal(&payload) else { return };
                    if socket.send(Message::Binary(frame)).await.is_err() { return; }
                }
                continue;
            }
            received = tokio::time::timeout(WEBSOCKET_IDLE_TIMEOUT, socket.recv()) => received,
        };
        let message = match received {
            Ok(Some(Ok(message))) => message,
            Ok(Some(Err(error))) => {
                warn!(%error, "encrypted Companion receive failed");
                return;
            }
            Ok(None) | Err(_) => return,
        };
        let Message::Binary(frame) = message else {
            if matches!(message, Message::Close(_)) {
                return;
            }
            if matches!(message, Message::Ping(_) | Message::Pong(_)) {
                continue;
            }
            warn!("cleartext application frame rejected after Companion pairing");
            let _ = socket.send(Message::Close(None)).await;
            return;
        };

        let plaintext = match pairing.reader.open(&frame) {
            Ok(plaintext) => plaintext,
            Err(error) => {
                warn!(%error, "encrypted Companion frame rejected");
                return;
            }
        };
        let request: ClientApplicationMessage = match serde_json::from_slice(&plaintext) {
            Ok(request) => request,
            Err(_) => {
                // Serde errors can quote an invalid string value from a private
                // prompt or credential field. Keep application bodies out of logs.
                warn!("decrypted Companion request is invalid JSON");
                return;
            }
        };
        if (pairing.policy == ClientPolicy::NotificationSender
            && !matches!(&request, ClientApplicationMessage::NotificationV1(_)))
            || (pairing.policy == ClientPolicy::ExecutionController
                && !matches!(&request, ClientApplicationMessage::CodexV1(_)))
        {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        let watch = match &request {
            ClientApplicationMessage::CodexV1(r) if pairing.policy == ClientPolicy::ExecutionController => match &r.command {
                polar_station_protocol::CodexCommandV1::ReadThreadPage { turn_id: None, endpoint_id, thread_id, before: None, watch: true } =>
                    Some((endpoint_id.clone(), thread_id.clone())),
                _ => None,
            },
            _ => None,
        };
        // Arm before the head read so changes during the reply are retained.
        if watch.is_some() && watched.is_empty() {
            if let Some(rx) = changes.as_mut() { *rx = rx.resubscribe(); }
        }
        let subscribing = pairing.policy == ClientPolicy::NotificationSender
            && matches!(&request,ClientApplicationMessage::NotificationV1(r) if matches!(&r.command,polar_station_protocol::NotificationCommandV1::Connector{command} if matches!(command.as_ref(),polar_station_protocol::ConnectorCommandV1::Subscribe{..})));
        let response =
            process_application_request(&state, &pairing.principal, pairing.policy, false, None, request).await;
        if let Some(key) = watch {
            if matches!(&response, HostApplicationMessage::CodexV1(r) if matches!(r.result, polar_station_protocol::CodexResultV1::ThreadPage { .. })) {
                watched.insert(key);
                // Reconnect invalidates outstanding reads if the peer exhausts its watch window.
                if watched.len() > 128 { return; }
            }
        }
        if subscribing
            && matches!(&response,HostApplicationMessage::NotificationV1(r) if matches!(&r.result,polar_station_protocol::NotificationResultV1::Connector{result} if matches!(result.as_ref(),polar_station_protocol::ConnectorResultV1::Inbound{..})))
        {
            connector_subscription = true;
        }
        let payload = match serde_json::to_vec(&response) {
            Ok(payload) => payload,
            Err(error) => {
                warn!(%error, "failed to encode Companion response");
                return;
            }
        };
        let frame = match pairing.writer.seal(&payload) {
            Ok(frame) => frame,
            Err(error) => {
                warn!(%error, "failed to encrypt Companion response");
                return;
            }
        };
        if socket.send(Message::Binary(frame)).await.is_err() {
            return;
        }
    }
}

async fn receive_pairing_client_message(socket: &mut WebSocket) -> Result<PairingClientMessage> {
    let message = socket
        .recv()
        .await
        .context("Companion closed before pairing completed")?
        .context("failed to receive Companion pairing message")?;
    let Message::Text(text) = message else {
        anyhow::bail!("pairing messages must be text JSON");
    };
    let message: PairingClientMessage =
        serde_json::from_str(&text).context("pairing message is invalid JSON")?;
    message.validate().context("pairing message is invalid")?;
    Ok(message)
}

async fn send_pairing_host_message(
    socket: &mut WebSocket,
    message: &PairingHostMessage,
) -> Result<()> {
    message
        .validate()
        .context("Host pairing message is invalid")?;
    let json = serde_json::to_string(message).context("failed to encode pairing message")?;
    socket
        .send(Message::Text(json))
        .await
        .context("failed to send pairing message")
}

async fn send_pairing_error(socket: &mut WebSocket, code: &str, message: &str, retryable: bool) {
    let _ = send_pairing_host_message(
        socket,
        &PairingHostMessage::Error {
            error: ProtocolError::new(code, message, retryable),
        },
    )
    .await;
}

fn hello_validation(host_id: &str, expected_host_id: &str, protocol_version: u32) -> Result<()> {
    if protocol_version != PROTOCOL_VERSION {
        anyhow::bail!("protocol version mismatch");
    }
    if host_id != expected_host_id {
        anyhow::bail!("Host identity mismatch");
    }
    Ok(())
}

#[tracing::instrument(target="polar_station_operation", name="host_tmux_request", skip_all,
    fields(component="Host", request_id=request.request_id.as_str()))]
async fn process_request(
    state: &AppState,
    principal: &str,
    policy: ClientPolicy,
    request: ClientEnvelope,
) -> HostEnvelope {
    let request_id = request.request_id.clone();
    let execution_target = request.execution_target.clone();
    let target = state.targets.get(execution_target.as_str());
    let revision = target.as_ref().map_or(0, RegisteredTarget::revision);

    let outcome = if let Err(error) = request.validate() {
        DispatchOutcome {
            result: protocol_failure(
                "invalid_request",
                &format!("the request is invalid: {error}"),
                false,
            ),
            revision,
        }
    } else if policy == ClientPolicy::Mobile
        && MobileCommandPolicy::validate(&request.command).is_err()
    {
        DispatchOutcome {
            result: protocol_failure(
                "command_not_allowed",
                "the command is not available to Companion clients",
                false,
            ),
            revision,
        }
    } else if policy == ClientPolicy::DesktopSanitized
        && !sanitized_desktop_command_allowed(&request.command)
    {
        DispatchOutcome {
            result: protocol_failure(
                "command_not_allowed",
                "the Linux frontend may only inspect sanitized state, request typed attach, or dispatch typed frontend actions",
                false,
            ),
            revision,
        }
    } else if let Some(target) = target {
        if request.command.is_mutation() {
            dispatch_cached_mutation(state, principal, target, policy, request, None).await
        } else {
            dispatch_observed_read(state, target, policy, request.command).await
        }
    } else {
        DispatchOutcome {
            result: protocol_failure(
                "execution_target_not_found",
                "the selected execution target is not configured",
                false,
            ),
            revision,
        }
    };

    HostEnvelope {
        protocol_version: PROTOCOL_VERSION,
        request_id,
        execution_target,
        revision: outcome.revision,
        result: outcome.result,
    }
}

async fn process_application_request(
    state: &AppState,
    principal: &str,
    policy: ClientPolicy,
    trusted_private_key_client: bool,
    local_controls: Option<polar_station_protocol::HostControlVersionsV1>,
    request: ClientApplicationMessage,
) -> HostApplicationMessage {
    match request {
        ClientApplicationMessage::CodexV1(request) => {
            let unavailable = polar_station_protocol::CodexResponseEnvelopeV1 {
                protocol_version: PROTOCOL_VERSION,
                api: polar_station_protocol::CodexApiV1::CodexV1,
                request_id: request.request_id.clone(),
                owner_host_id: state.identity.host_id().to_owned(),
                result: polar_station_protocol::CodexResultV1::Error {
                    code: "codex_control_unavailable".into(),
                },
            };
            #[cfg(feature = "codex-control")]
            let response = match state.codex.as_ref().filter(|_| {
                !matches!(
                    policy,
                    ClientPolicy::Mobile | ClientPolicy::NotificationSender
                )
            }) {
                Some(service) => {
                    service
                        .dispatch(
                            principal,
                            policy != ClientPolicy::ExecutionController,
                            *request,
                        )
                        .await
                }
                None => unavailable,
            };
            #[cfg(not(feature = "codex-control"))]
            let response = unavailable;
            HostApplicationMessage::CodexV1(Box::new(response))
        }
        ClientApplicationMessage::NotificationV1(request) => {
            if matches!(
                request.command,
                polar_station_protocol::NotificationCommandV1::Connector { .. }
            ) && !matches!(
                policy,
                ClientPolicy::Mobile | ClientPolicy::ExecutionController
            ) {
                if let Some(service) = &state.connectors {
                    return HostApplicationMessage::NotificationV1(Box::new(service.dispatch(
                        principal,
                        policy != ClientPolicy::NotificationSender,
                        *request,
                    )));
                }
            }
            let response = match state.imessage.as_ref().filter(|_| {
                !matches!(
                    policy,
                    ClientPolicy::Mobile | ClientPolicy::ExecutionController
                )
            }) {
                None => polar_station_protocol::NotificationResponseEnvelopeV1 {
                    protocol_version: PROTOCOL_VERSION,
                    api: request.api,
                    request_id: request.request_id,
                    result: polar_station_protocol::NotificationResultV1::Error {
                        code: if matches!(
                            policy,
                            ClientPolicy::Mobile | ClientPolicy::ExecutionController
                        ) {
                            "scope_denied"
                        } else {
                            "sender_unavailable"
                        }
                        .into(),
                    },
                },
                Some(sender) => {
                    sender
                        .dispatch(
                            principal,
                            policy != ClientPolicy::NotificationSender,
                            *request,
                        )
                        .await
                }
            };
            HostApplicationMessage::NotificationV1(Box::new(response))
        }
        ClientApplicationMessage::ControlCenterV1(request) => {
            let reason = match &request.command {
                polar_station_protocol::ControlCenterCommandV1::HostTransfer { .. } => "host_transfer",
                polar_station_protocol::ControlCenterCommandV1::GetProjection => "get_projection",
                polar_station_protocol::ControlCenterCommandV1::PrepareSessionPlacements { .. } => "prepare_session_placements",
                polar_station_protocol::ControlCenterCommandV1::SessionEditor { .. } => "session_editor",
                polar_station_protocol::ControlCenterCommandV1::SubmitIntent { .. } => "submit_intent",
            };
            let span = tracing::info_span!(target:"polar_station_operation", "host_control_request",
                component="Host", request_id=request.request_id.as_str(), reason, outcome="cancelled");
            let response = state
                .control_center
                .dispatch_with_private_key_client(principal, *request, trusted_private_key_client)
                .instrument(span.clone())
                .await;
            span.record(
                "outcome",
                if matches!(
                    &response.result,
                    polar_station_protocol::ControlCenterResultV1::Error { .. }
                ) {
                    "failed"
                } else {
                    "ok"
                },
            );
            HostApplicationMessage::ControlCenterV1(Box::new(response))
        }
        ClientApplicationMessage::ColumbusV1(request) => {
            use polar_station_protocol::columbus::{ColumbusCommand, ColumbusResponse, ColumbusResult};
            let history = matches!(&request.command, ColumbusCommand::HistorySources {}
                | ColumbusCommand::HistoryStart { .. } | ColumbusCommand::HistoryNext { .. }
                | ColumbusCommand::HistoryCancel { .. });
            // Only active, same-user desktop registrations supply negotiated
            // controls. Sanitized tmux access does not disable an explicit scan.
            let result = if !matches!(policy, ClientPolicy::DesktopFull | ClientPolicy::DesktopSanitized)
                || (history && !local_controls.is_some_and(|versions| versions.desktop.is_some()
                    && versions.permits(ApplicationStateApiV1::CodexV1))) {
                ColumbusResult::Error { code: "command_not_allowed".into() }
            } else if request.validate().is_err() {
                ColumbusResult::Error { code: "invalid_request".into() }
            } else {
                #[cfg(feature = "codex-control")]
                {
                    match state.codex.as_ref().and_then(|service|service.columbus.get().map(|store|(service,store))) {
                        Some((service,store))=>{
                            let result=match request.command{
                                command @ (ColumbusCommand::HistorySources{} | ColumbusCommand::HistoryStart{..} |
                                           ColumbusCommand::HistoryNext{..} | ColumbusCommand::HistoryCancel{..}) => {
                                    service.manual_history(principal, command).await
                                }
                                ColumbusCommand::Search{query,offset,limit}=>store.search(query,offset as usize,usize::from(limit)).await.map(|(total,hits)|ColumbusResult::Page{total,hits}),
                                ColumbusCommand::Candidates{query}=>store.natural_candidates(&query).await.map(|(total,hits)|ColumbusResult::Page{total,hits}),
                                ColumbusCommand::PrepareSearch{query,target}=>service.prepare_columbus(query,target).await,
                                ColumbusCommand::Ask{query}=>service.ask_columbus(query).await,
                                ColumbusCommand::Narrow{view_id,filter}=>store.narrow(&view_id,filter),
                                ColumbusCommand::Refine{view_id,query}=>service.refine_columbus(&view_id,query).await,
                                ColumbusCommand::TreeDraft{view_id,sources,target}=>store.prepare_filing(&view_id,sources,target).await,
                                ColumbusCommand::ConfirmFiling{view_id,draft,sequence,request}=>store.confirm_filing(&view_id,*draft,sequence,request).await,
                                ColumbusCommand::ActiveExplorer{tree}=>store.active_explorer(tree).await,
                                ColumbusCommand::SaveTree{view_id,draft,base}=>store.save_tree(&view_id,*draft,base,request.request_id.clone()).await,
                                ColumbusCommand::ImportSavedClassification{revision}=>store.import_saved_classification(revision).await.map(|(tree,sequence)|ColumbusResult::ActiveTree{tree,sequence}),
                                ColumbusCommand::SavedResults{cursor}=>store.saved_results(cursor.map(|c|(c.saved_ms,c.id))).await,
                                ColumbusCommand::OpenSavedResult{id,result_page}=>store.open_saved_result(id,result_page).await,
                                ColumbusCommand::SavedTrees{}=>store.saved_trees(None).await,
                                ColumbusCommand::TreeVersions{tree,offset}=>store.saved_trees(Some((tree,offset))).await,
                                ColumbusCommand::EditSaved{revision}=>store.edit_saved(revision).await,
                                ColumbusCommand::SavedExplorer{revision}=>store.saved_explorer(revision).await,
                                ColumbusCommand::ReviewResultPage{view_id}=>store.publish_result_page(&view_id).await,
                                ColumbusCommand::ReviewExplorer{view_id}=>store.review_explorer(&view_id).await,
                                ColumbusCommand::ContinueReview{search_id,offset}=>service.continue_columbus(search_id,offset).await,
                                ColumbusCommand::Preview{source,input_id,before}=>service.preview_columbus(source,input_id,before).await,
                                ColumbusCommand::Open{sources}=>service.open_columbus(sources).await,
                                ColumbusCommand::Explorer{query,sources}=>store.explorer(query,sources).await,
                                ColumbusCommand::ExplorerChunk{digest,offset}=>store.explorer_chunk(digest,offset),
                            };
                            result.and_then(|result|store.transfer_answer(result)).unwrap_or_else(|error|{tracing::warn!(%error,"Columbus request failed");ColumbusResult::Error{code:format!("Columbus: {error}")}})
                        }
                        None=>ColumbusResult::Error{code:"codex_unavailable".into()}
                    }
                }
                #[cfg(not(feature = "codex-control"))]
                { ColumbusResult::Error { code: "codex_unavailable".into() } }
            };
            HostApplicationMessage::ColumbusV1(Box::new(ColumbusResponse {
                protocol_version: PROTOCOL_VERSION, api: request.api, request_id: request.request_id, result,
            }))
        }
        ClientApplicationMessage::InboxV1(request) => {
            if policy == ClientPolicy::Mobile {
                HostApplicationMessage::InboxV1(Box::new(
                    polar_station_protocol::InboxResponseEnvelopeV1 {
                        protocol_version: PROTOCOL_VERSION,
                        api: request.api,
                        request_id: request.request_id,
                        event_revision: 0,
                        result: polar_station_protocol::InboxResultV1::Error {
                            error: ProtocolError::new(
                                "command_not_allowed",
                                "Companion clients cannot read or edit the desktop Inbox",
                                false,
                            ),
                            message: None,
                        },
                    },
                ))
            } else {
                HostApplicationMessage::InboxV1(Box::new(state.inbox.dispatch(*request).await))
            }
        }
        ClientApplicationMessage::ResourcesV1(request) => {
            let desktop_files = matches!(request.command, polar_station_protocol::ResourcesCommandV1::FileBrowser { .. });
            let local_desktop = matches!(policy, ClientPolicy::DesktopFull | ClientPolicy::DesktopSanitized);
            if policy == ClientPolicy::Mobile || (desktop_files && !local_desktop) {
                let revision = state.resources.current_revision().await;
                HostApplicationMessage::ResourcesV1(Box::new(
                    polar_station_protocol::ResourcesResponseEnvelopeV1 {
                        protocol_version: PROTOCOL_VERSION,
                        api: request.api,
                        request_id: request.request_id,
                        revision,
                        result: polar_station_protocol::ResourcesResultV1::Error {
                            error: ProtocolError::new(
                                "command_not_allowed",
                                "Companion clients cannot read or edit the desktop Resource catalog",
                                false,
                            ),
                            projection: None,
                        },
                    },
                ))
            } else {
                #[cfg(feature = "codex-control")]
                let response=state.resources.dispatch_from_session(*request,state.codex.clone(),Some(crate::host::resource_service::SessionFileContext {
                    lifecycle: &state.session_lifecycle,
                    targets: &state.targets,
                    ssh: &state.ssh_connections,
                })).await;
                #[cfg(not(feature = "codex-control"))]
                let response=state.resources.dispatch(*request).await;
                HostApplicationMessage::ResourcesV1(Box::new(response))
            }
        }
        ClientApplicationMessage::SettingsV1(request) => {
            if policy == ClientPolicy::Mobile {
                HostApplicationMessage::SettingsV1(Box::new(
                    polar_station_protocol::SettingsResponseEnvelopeV1 {
                        protocol_version: PROTOCOL_VERSION,
                        api: request.api,
                        request_id: request.request_id,
                        revision: 0,
                        result: polar_station_protocol::SettingsResultV1::Error {
                            tmux_status_bar: None,
                            error: ProtocolError::new(
                                "command_not_allowed",
                                "Companion clients cannot read or edit desktop Settings",
                                false,
                            ),
                            projection: None,
                        },
                    },
                ))
            } else {
                match &state.settings {
                    Some(settings) => HostApplicationMessage::SettingsV1(Box::new(
                        settings.dispatch(*request, polar_station_runtime::services::settings_service::SettingsSessionAccess {
                            terminals: &state.terminal_consumers,
                            lifecycle: &state.session_lifecycle,
                            targets: &state.targets,
                            ssh: &state.ssh_connections,
                            #[cfg(feature = "codex-control")]
                            codex: state.codex.as_deref(),
                        }).await,
                    )),
                    None => HostApplicationMessage::SettingsV1(Box::new(
                        polar_station_protocol::SettingsResponseEnvelopeV1 {
                            protocol_version: PROTOCOL_VERSION,
                            api: request.api,
                            request_id: request.request_id,
                            revision: 0,
                            result: polar_station_protocol::SettingsResultV1::Error {
                                tmux_status_bar: None,
                                error: ProtocolError::new(
                                    "settings_unavailable",
                                    "Settings are unavailable",
                                    true,
                                ),
                                projection: None,
                            },
                        },
                    )),
                }
            }
        }
        ClientApplicationMessage::TmuxV1(request) => {
            HostApplicationMessage::TmuxV1(process_request(state, principal, policy, request).await)
        }
        ClientApplicationMessage::WorkspaceV1(request) => {
            if matches!(request.command, WorkspaceCommandV1::GetSessionTabs { .. }) {
                return HostApplicationMessage::WorkspaceV1(workspace_relay_error(
                    &request, "command_not_allowed", "Use the authorized mobile Sessions catalog", false,
                ));
            }
            if policy == ClientPolicy::Mobile {
                if !mobile_workspace_command_allowed(&request.command) {
                    return HostApplicationMessage::WorkspaceV1(workspace_relay_error(
                        &request,
                        "command_not_allowed",
                        "the Workspace command is not available to Companion clients",
                        false,
                    ));
                }
                return HostApplicationMessage::WorkspaceV1(
                    state
                        .frontends
                        .relay_workspace(state.host.platform, request)
                        .await,
                );
            }
            // Workspace messages are relayed to the native owner, never exported
            // from a Host mirror or used as Session recovery input.
            HostApplicationMessage::WorkspaceV1(
                state
                    .frontends
                    .relay_workspace(state.host.platform, request)
                    .await,
            )
        }
    }
}

fn mobile_workspace_command_allowed(command: &WorkspaceCommandV1) -> bool {
    matches!(
        command,
        WorkspaceCommandV1::GetCatalog
            | WorkspaceCommandV1::GetWorkspace
            | WorkspaceCommandV1::SelectWorkspace { .. }
            | WorkspaceCommandV1::SelectTab { .. }
            | WorkspaceCommandV1::SetDisplayMode { .. }
            | WorkspaceCommandV1::SelectFocusPane { .. }
            | WorkspaceCommandV1::Open
            | WorkspaceCommandV1::Repair
            | WorkspaceCommandV1::FocusPrevious
            | WorkspaceCommandV1::FocusNext
            | WorkspaceCommandV1::FocusSidebarSlot { .. }
    )
}

fn sanitized_desktop_command_allowed(command: &ClientCommand) -> bool {
    matches!(
        command,
        ClientCommand::Ping
            | ClientCommand::GetHost
            | ClientCommand::ListExecutionTargets
            | ClientCommand::GetSnapshot
            | ClientCommand::ListSessions
            | ClientCommand::ListWindows { .. }
            | ClientCommand::ListPanes { .. }
            | ClientCommand::PrepareAttach { .. }
            | ClientCommand::AwaitAttachRecovery { .. }
            | ClientCommand::Frontend {
                action: FrontendCommand::Activate
                    | FrontendCommand::OpenSession { .. }
                    | FrontendCommand::FocusPane { .. }
                    | FrontendCommand::Refresh,
            }
    )
}

async fn dispatch_cached_mutation(
    state: &AppState,
    principal: &str,
    target: RegisteredTarget,
    policy: ClientPolicy,
    request: ClientEnvelope,
    reference: Option<polar_station_session::SessionReference>,
) -> DispatchOutcome {
    let key = RequestCacheKey {
        principal: principal.to_string(),
        execution_target: request.execution_target.to_string(),
        request_id: request.request_id.clone(),
    };
    let entry = state.request_cache.lock().await.entry(key);
    let mut completed = entry.completed.lock().await;
    if let Some(cached) = completed.as_ref() {
        return if cached.command == request.command
            && cached.expected_revision == request.expected_revision
            && cached.reference == reference
        {
            cached.outcome.clone()
        } else {
            DispatchOutcome {
                result: protocol_failure(
                    "request_id_conflict",
                    "this principal already used the request ID for another mutation",
                    false,
                ),
                revision: target.revision(),
            }
        };
    }

    // The typed Session path carries an original Pane proof, never a management
    // snapshot revision. Its guard owns the target gate and the one point read.
    let outcome = match reference.as_ref() {
        Some(reference) => session_management::guarded_input(state, &target, request.command.clone(), reference).await,
        None => dispatch_management_mutation(state, &target, policy, &request).await,
    };
    *completed = Some(CachedMutation {
        expected_revision: request.expected_revision,
        command: request.command,
        reference,
        outcome: outcome.clone(),
    });
    drop(completed);
    drop(entry);

    state.request_cache.lock().await.trim_completed();
    outcome
}

async fn dispatch_management_mutation(
    state: &AppState,
    target: &RegisteredTarget,
    policy: ClientPolicy,
    request: &ClientEnvelope,
) -> DispatchOutcome {
    let operation_gate = target.operation_gate();
    let mut operation_guard = Some(operation_gate.write().await);
    let (revision, observed_topology) = match refresh_target_revision(state, target).await {
        Ok(observation) => observation,
        Err(error) => return DispatchOutcome {
            result: HostResult::Error { error },
            revision: target.revision(),
        },
    };
    if request.expected_revision.is_some_and(|expected| expected != revision) {
        return DispatchOutcome {
            result: protocol_failure(
                "stale_snapshot",
                "the selected execution target changed; refresh before retrying",
                true,
            ),
            revision,
        };
    }
    let command = request.command.clone();
    let refresh_snapshot = matches!(
        command,
        ClientCommand::Frontend {
            action: FrontendCommand::Refresh
        }
    )
    .then(|| MobileTmuxSnapshot::from(&observed_topology));
    let revision_before_dispatch = target.revision();
    if matches!(command, ClientCommand::Frontend { action:FrontendCommand::ShowSession { .. } }) {
        // Native view attachment needs this same target's execution gate.
        drop(operation_guard.take());
    }
    let mut outcome = dispatch_command(
        state, target.clone(), policy, command.clone(), refresh_snapshot,
    ).await;
    if target.revision() == revision_before_dispatch
        && outcome_may_have_mutated(&command, &outcome.result)
    {
        let topology = target.management_topology(&state.ssh_connections).await.ok();
        target.record_mutation(topology);
    }
    outcome.revision = target.revision();
    outcome
}

fn outcome_may_have_mutated(command: &ClientCommand, result: &HostResult) -> bool {
    if matches!(
        command,
        ClientCommand::Frontend {
            action: FrontendCommand::Refresh | FrontendCommand::ShowSession { .. }
        }
    ) {
        return false;
    }
    if command.is_tmux_mutation() {
        return true;
    }
    match result {
        HostResult::Error { error } => matches!(
            error.code.as_str(),
            "tmux_applied_snapshot_unavailable" | "frontend_applied_snapshot_unavailable"
        ),
        HostResult::FrontendCompleted { completion, .. } => {
            completion.status != FrontendCompletionStatus::FrontendFailed
        }
        _ => true,
    }
}

async fn dispatch_observed_read(
    state: &AppState,
    target: RegisteredTarget,
    policy: ClientPolicy,
    command: ClientCommand,
) -> DispatchOutcome {
    if matches!(command, ClientCommand::AwaitAttachRecovery { .. }) {
        return dispatch_command(state, target, policy, command, None).await;
    }
    let operation_gate = target.operation_gate();
    let _operation_guard = operation_gate.read().await;
    if command_observes_target(&command) {
        if let Err(error) = refresh_target_revision(state, &target).await {
            return DispatchOutcome {
                result: HostResult::Error { error },
                revision: target.revision(),
            };
        }
    }
    let mut outcome = dispatch_command(state, target.clone(), policy, command, None).await;
    outcome.revision = target.revision();
    outcome
}

async fn refresh_target_revision(
    state: &AppState,
    target: &RegisteredTarget,
) -> Result<(u64, TmuxTopologySnapshot), ProtocolError> {
    let topology = target.management_topology(&state.ssh_connections).await?;
    let revision = target.record_topology_observation(topology.clone());
    Ok((revision, topology))
}

fn command_observes_target(command: &ClientCommand) -> bool {
    matches!(
        command,
        ClientCommand::ListWindows { .. }
            | ClientCommand::ListPanes { .. }
            | ClientCommand::ListClients
    )
}

async fn dispatch_command(
    state: &AppState,
    target: RegisteredTarget,
    policy: ClientPolicy,
    command: ClientCommand,
    refresh_snapshot: Option<MobileTmuxSnapshot>,
) -> DispatchOutcome {
    if let ClientCommand::Frontend { action } = &command {
        return dispatch_frontend_command(state, target, action.clone(), refresh_snapshot).await;
    }
    debug_assert!(refresh_snapshot.is_none());

    let system_result = match &command {
        ClientCommand::Ping => Some(HostResult::Pong),
        ClientCommand::GetHost => Some(HostResult::Host {
            host: state.host.clone(),
        }),
        ClientCommand::GetCompanionPairing if policy == ClientPolicy::DesktopFull => {
            let pairing_code = state.identity.pairing_code();
            Some(HostResult::CompanionPairing {
                pairing: CompanionPairingPayloadV1::new(
                    state.identity.host_id(),
                    pairing_code.as_str(),
                    state.connected_companions.load(Ordering::Acquire) as u32,
                    state.companion_listener_ready,
                )
                .expect("Host identity always produces a valid pairing payload"),
            })
        }
        ClientCommand::GetCompanionPairing => Some(protocol_failure(
            "command_not_allowed",
            "the Companion pairing credential is available only to the local Mac frontend",
            false,
        )),
        ClientCommand::ListExecutionTargets => Some(HostResult::ExecutionTargets {
            targets: state.targets.descriptors(),
        }),
        _ => None,
    };
    if let Some(result) = system_result {
        return DispatchOutcome {
            result,
            revision: target.revision(),
        };
    }
    target.dispatch_management(&state.ssh_connections, &state.session_lifecycle, policy, command).await
}

async fn dispatch_frontend_command(
    state: &AppState,
    target: RegisteredTarget,
    action: FrontendCommand,
    refresh_snapshot: Option<MobileTmuxSnapshot>,
) -> DispatchOutcome {
    if matches!(action, FrontendCommand::ShowSession { .. }) {
        return DispatchOutcome { result:protocol_failure("session_reference_required", "Use the typed Session show operation", false), revision:target.revision() };
    }
    let is_refresh = matches!(action, FrontendCommand::Refresh);
    if is_refresh != refresh_snapshot.is_some() {
        return DispatchOutcome {
            result: protocol_failure(
                "frontend_snapshot_unavailable",
                "the Host could not supply the observed snapshot for this frontend action",
                true,
            ),
            revision: target.revision(),
        };
    }
    let (attach_plan, focus_snapshot, revision) = match target
        .prepare_frontend(&state.ssh_connections, &state.session_lifecycle, &action).await
    {
        Ok(prepared) => prepared,
        Err(error) => return DispatchOutcome {
            result: HostResult::Error { error },
            revision: target.revision(),
        },
    };
    let tmux_was_applied = matches!(action, FrontendCommand::FocusPane { .. });
    let frontend_result = state
        .frontends
        .dispatch(
            state.host.platform,
            ExecutionTarget::new(target.id().to_string()).expect("registered target IDs are valid"),
            revision,
            action,
            attach_plan,
            refresh_snapshot.clone(),
        )
        .await;
    let frontend_was_accepted = matches!(frontend_result, HostResult::Accepted);
    let (status, frontend_error) = frontend_completion(tmux_was_applied, frontend_result);
    let snapshot = match (focus_snapshot, refresh_snapshot) {
        (Some(snapshot), None) => MobileTmuxSnapshot::from(&snapshot),
        (None, Some(snapshot)) => snapshot,
        (None, None) => match target.management_topology(&state.ssh_connections).await {
            Ok(snapshot) => {
                if tmux_was_applied {
                    target.align_published_mutation_topology(snapshot.clone());
                }
                MobileTmuxSnapshot::from(&snapshot)
            }
            Err(_) => {
                let code = if tmux_was_applied {
                    "tmux_applied_snapshot_unavailable"
                } else if frontend_was_accepted {
                    "frontend_applied_snapshot_unavailable"
                } else {
                    "frontend_snapshot_unavailable"
                };
                return DispatchOutcome {
                    result: protocol_failure(
                        code,
                        "the frontend action completed but its resulting tmux snapshot is unavailable",
                        true,
                    ),
                    revision,
                };
            }
        },
        (Some(_), Some(_)) => unreachable!("focus and refresh snapshots are exclusive"),
    };
    DispatchOutcome {
        result: HostResult::FrontendCompleted {
            completion: FrontendCompletion {
                status,
                frontend_error,
            },
            snapshot,
        },
        revision,
    }
}

fn frontend_completion(
    tmux_was_applied: bool,
    frontend_result: HostResult,
) -> (FrontendCompletionStatus, Option<ProtocolError>) {
    match frontend_result {
        HostResult::Accepted => (FrontendCompletionStatus::Applied, None),
        HostResult::Error { .. } => (
            if tmux_was_applied {
                FrontendCompletionStatus::TmuxAppliedFrontendFailed
            } else {
                FrontendCompletionStatus::FrontendFailed
            },
            Some(ProtocolError::new(
                "frontend_failed",
                "the desktop frontend could not complete the requested action",
                true,
            )),
        ),
        _ => (
            if tmux_was_applied {
                FrontendCompletionStatus::TmuxAppliedFrontendFailed
            } else {
                FrontendCompletionStatus::FrontendFailed
            },
            Some(ProtocolError::new(
                "frontend_invalid_ack",
                "the desktop frontend returned an invalid acknowledgement",
                false,
            )),
        ),
    }
}

fn host_descriptor(identity: &HostIdentity, targets: &StationExecutionResources) -> HostDescriptor {
    let host_name = ["HOSTNAME", "COMPUTERNAME"]
        .into_iter()
        .filter_map(|variable| env::var(variable).ok())
        .find_map(|name| display_host_name(&name))
        .or_else(computer_name)
        .unwrap_or_else(|| "Polar Station Host".to_owned());
    HostDescriptor {
        protocol_version: PROTOCOL_VERSION,
        host_id: identity.host_id().to_string(),
        host_name,
        platform: HostPlatform::current(),
        host_version: env!("CARGO_PKG_VERSION").to_string(),
        capabilities: HostCapabilities {
            tmux_read: true,
            tmux_write: true,
            frontend_control: true,
            remote_tmux: targets.has_remote_target(),
            wsl_tmux: false,
            workspace_api_versions: vec![WORKSPACE_API_VERSION],
            resources_api_versions: vec![polar_station_protocol::RESOURCES_API_VERSION],
            presentation_api_versions: Vec::new(),
            session_runtime_api_versions: vec![SESSION_RUNTIME_API_VERSION],
            ssh_multiplex_required: targets.has_remote_target(),
        },
    }
}

fn display_host_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

fn computer_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    if let Some(name) = std::process::Command::new("/usr/sbin/scutil")
        .args(["--get", "ComputerName"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|name| display_host_name(&name))
    {
        return Some(name);
    }

    #[cfg(unix)]
    {
        let mut name = [0u8; 256];
        // gethostname writes at most the supplied buffer length.
        if unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len()) } == 0 {
            return std::ffi::CStr::from_bytes_until_nul(&name)
                .ok()
                .and_then(|name| name.to_str().ok())
                .and_then(display_host_name);
        }
    }
    None
}

#[cfg(unix)]
async fn run_local_listener(
    listener: tokio::net::UnixListener,
    state: Arc<AppState>,
    mut stopped: tokio::sync::oneshot::Receiver<()>,
) -> Result<()> {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        let (stream, _) = tokio::select! {
            _ = &mut stopped => {
                let start = std::time::Instant::now();
                tracing::info!(target: "polar_station_operation", component="Host", event="ipc_connections_stopping", count=connections.len());
                connections.shutdown().await;
                tracing::info!(target: "polar_station_operation", component="Host", event="ipc_connections_stopped", live=connections.len(), wait_us=start.elapsed().as_micros() as u64);
                return Ok(());
            },
            _ = connections.join_next(), if !connections.is_empty() => continue,
            result = listener_lifecycle::accept(&listener, &state.ipc_ready) => result.context("failed to accept local IPC connection")?,
        };
        let connection_state = state.clone();
        connections.spawn(async move {
            if let Err(error) = serve_local_connection(stream, connection_state).await {
                warn!(error = %format!("{error:#}"), "local frontend connection closed");
            }
        });
    }
}

#[cfg(unix)]
async fn serve_local_connection(
    mut stream: tokio::net::UnixStream,
    state: Arc<AppState>,
) -> Result<()> {
    let peer_uid = stream.peer_cred().context("read local frontend peer credentials")?.uid();
    let first = tokio::time::timeout(
        AUTH_TIMEOUT,
        local_ipc::read_json_frame::<_, LocalClientFrame>(&mut stream),
    )
    .await
    .context("local frontend registration timed out")??
    .context("local frontend disconnected before registration")?;
    first
        .validate()
        .context("invalid local frontend registration")?;
    // Only this bounded one-request profile accepts an OS-root supervisor.
    // Root does not gain a desktop/terminal registration in another user's Host.
    if let LocalClientFrame::ExtensionRequest { request } = &first {
        #[cfg(feature="codex-control")]
        if request.extension == "polar.station.explorer-page" {
            local_ipc::verify_peer(&stream)?;
            anyhow::ensure!(request.version == 1,"Unsupported Explorer page transport");
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct PageRequest { ticket:uuid::Uuid, prefer_handle:bool }
            let page_request: PageRequest=serde_json::from_value(request.payload.clone())?;
            let store=state.codex.as_ref().and_then(|s|s.columbus.get()).context("Explorer result page expired")?;
            let socket=stream.into_std()?;
            socket.set_nonblocking(false)?;
            store.deliver_result_page(page_request.ticket, socket, page_request.prefer_handle).await?;
            return Ok(());
        }
        if request.extension == crate::dictate_host::EXTENSION {
            local_ipc::verify_peer(&stream)?;
            if request.payload.get("op").and_then(serde_json::Value::as_str) == Some("subscribe_history") {
                let service=state.dictate.as_ref().context("Voice could not initialize; open Settings → Voice diagnostics")?;
                return service.serve_history(stream, request.clone()).await;
            }
            if request.payload.get("op").and_then(serde_json::Value::as_str) == Some("subscribe") {
                let service=state.dictate.as_ref().context("Voice could not initialize; open Settings → Voice diagnostics")?;
                return service.serve_preview(stream, request.clone()).await;
            }
            use polar_local_access_contract::{LocalExtensionResponseV1,LocalExtensionResultV1};
            let result = async {
                anyhow::ensure!(request.version == 1,"Update Polar Station Host to use Voice");
                let service=state.dictate.as_ref().context("Voice could not initialize; open Settings → Voice diagnostics")?;
                service.request(request.payload.clone()).await
            }.await;
            let result=match result {
                Ok(payload)=>LocalExtensionResultV1::Success {payload},
                Err(error)=>LocalExtensionResultV1::Rejected {error:polar_station_protocol::ProtocolError::new(
                    "dictate_request_failed",error.to_string().chars().take(400).collect::<String>(),false)},
            };
            let response=LocalExtensionResponseV1::for_request(request,result);
            response.validate()?;
            local_ipc::write_json_frame(&mut stream,&LocalHostFrame::ExtensionResponse {response}).await?;
            return Ok(());
        }
        if request.extension == "polar.station.health" {
            local_ipc::verify_peer(&stream)?;
            anyhow::ensure!(request.version == 1, "unsupported readiness probe");
            use polar_station_protocol::{StationBackendDescriptorV1, StationBackendAdmissionV1 as Admission};
            let instance = request.payload.get("frontend_instance_id").and_then(serde_json::Value::as_str);
            let admission = match state.frontends.registrations.lock().await.values().next() {
                None => Admission::Available,
                Some(active) if Some(active.instance_id.as_str()) == instance => Admission::CurrentClient,
                Some(_) => Admission::Occupied,
            };
            let sources:Vec<polar_station_protocol::HostRefV1>=serde_json::from_value(request.payload.get("sources").cloned().unwrap_or_else(||serde_json::json!([])))?;
            anyhow::ensure!(sources.len()<=256,"Too many Host references in backend preview");
            let mut source_associations=Vec::new();
            for source in sources {source.validate()?;if let Some(target_id)=state.targets.resolve_host_ref(&source){source_associations.push(polar_station_protocol::HostImportAssociationV1 {source,target_id});}}
            let descriptor = StationBackendDescriptorV1 {
                backend_selection_version: 1,
                host_id: state.identity.host_id().to_owned(),
                desktop_version: polar_station_protocol::DESKTOP_CONTROL_CONTRACT_VERSION,
                composition: state.composition.descriptor(),
                execution_uid: local_ipc::effective_uid(), admission, host: state.host.clone(), source_associations,
            };
            let response = polar_local_access_contract::LocalExtensionResponseV1::for_request(request,
                polar_local_access_contract::LocalExtensionResultV1::Success { payload: serde_json::to_value(descriptor)? });
            local_ipc::write_json_frame(&mut stream, &LocalHostFrame::ExtensionResponse { response }).await?;
            return Ok(());
        }
        if request.extension == polar_station_session::EXTENSION {
            anyhow::ensure!(peer_uid == local_ipc::effective_uid() || peer_uid == 0,"session control peer UID is not authorized");
            let response = session_management::local_request(&state,peer_uid,request.clone()).await;
            local_ipc::write_json_frame(&mut stream,&LocalHostFrame::ExtensionResponse { response }).await?;
            return Ok(());
        }
        if request.extension == polar_station_protocol::mobile_wire::MOBILE_OWNER_EXTENSION {
            local_ipc::verify_peer(&stream)?;
            let response = mobile_access::owner_request(&state, request.clone()).await;
            local_ipc::write_json_frame(&mut stream,&LocalHostFrame::ExtensionResponse { response }).await?;
            return Ok(());
        }
    }
    local_ipc::verify_peer(&stream)?;
    if let LocalClientFrame::ToolSetupTerminal { setup_id, size, term } = &first {
        return state.control_center.serve_tool_setup_terminal(stream, setup_id, *size, term).await;
    }
    if let LocalClientFrame::TerminalBridgeV2 { hello } = &first {
        return serve_terminal_bridge_versioned(stream, state, hello.base.clone(), true, hello.native_channel_id.clone(), hello.workspace_name.clone()).await;
    }
    if let LocalClientFrame::TerminalBridge { hello } = &first {
        return serve_terminal_bridge(stream, state, hello.clone()).await;
    }
    let LocalClientFrame::Register {
        host_control_versions,
        extensions: offered_extensions,
        ssh_address_lists,
        ssh_onboarding,
        frontend_id,
        platform,
        supported_actions,
        capabilities,
        frontend_instance_id,
        frontend_generation,
    } = first
    else {
        anyhow::bail!("first local IPC frame must register the frontend");
    };
    if platform != state.host.platform {
        anyhow::bail!("local frontend platform does not match the Host platform");
    }
    let supports_application_state_events =
        capabilities.contains(&FrontendCapability::ApplicationStateEventsV1);
    let supports_session_feed = capabilities.contains(&FrontendCapability::SessionFeedV1);
    let supports_workspace_relay = capabilities.contains(&FrontendCapability::WorkspaceRelayV1);
    let negotiated_controls = {
        let mut supported = host_control_versions.unwrap_or_default().negotiated();
        if supported.desktop.is_none() {
            local_ipc::write_json_frame(&mut stream, &LocalHostFrame::RegistrationRejected {
                error: polar_station_protocol::ProtocolError::new(
                    "desktop_version_mismatch",
                    "Install matching Polar Station desktop and Host versions together.",
                    false,
                ),
            }).await?;
            return Ok(());
        }
        #[cfg(feature = "codex-control")]
        if state.codex.is_none() {
            supported.codex = None;
        }
        #[cfg(not(feature = "codex-control"))]
        {
            supported.codex = None;
        }
        supported
    };

    let negotiated_extensions = state.extensions.negotiate(&offered_extensions)?;
    let (sender, mut receiver) = mpsc::channel(FRONTEND_OUTBOUND_CAPACITY);
    let registration_result = state
        .frontends
        .register_instance(
            frontend_id.clone(),
            platform,
            supported_actions,
            capabilities,
            sender.clone(),
            frontend_instance_id.context("desktop instance identity required; update the client")?,
            frontend_generation,
        )
        .await;
    let registration_id = match registration_result {
        Ok(id) => id,
        Err(error) => {
            let message = error.to_string();
            let code = if message.starts_with("client_busy") { "client_busy" } else { "stale_client_generation" };
            local_ipc::write_json_frame(&mut stream, &LocalHostFrame::RegistrationRejected {
                error: polar_station_protocol::ProtocolError::new(code, message, false),
            }).await?;
            return Ok(());
        }
    };
    state.frontends.attached.notify_one();
    let connection_result: Result<()> = async {
        sender
            .try_send(LocalHostFrame::Registered {
                host_control_versions: Some(negotiated_controls),
                extensions: negotiated_extensions.clone(),
                registration_id: registration_id.clone(),
                protocol_version: PROTOCOL_VERSION,
                host_id: state.identity.host_id().to_string(),
            })
            .context("failed to queue local registration acknowledgement")?;
        let trusted_private_key_client = polar_ssh::trusted_private_key_client(&stream).await;
        let (mut reader, mut writer) = stream.into_split();
        let (extension_event_sender, mut extension_event_receiver) = tokio::sync::mpsc::channel(32);
        let (replies, mut completed) = mpsc::channel::<polar_station_protocol::DesktopWireEvent>(FRONTEND_OUTBOUND_CAPACITY);
        let mut writer_task = AbortTaskOnDrop(tokio::spawn(async move {
            loop {
                let frame = tokio::select! {
                    biased;
                    Some(reply) = completed.recv() => {
                        if let polar_station_protocol::DesktopWireEvent::Frame(wire) = &reply {
                            wire.frame.validate().context("Host produced invalid reply")?;
                        }
                        write_local_frontend_frame(&mut writer, &reply, FRONTEND_WRITE_TIMEOUT).await?;
                        continue;
                    }
                    frame = receiver.recv() => match frame { Some(frame) => frame, None => break },
                    Some(event) = extension_event_receiver.recv() => LocalHostFrame::ExtensionEvent { event },
                };
                frame
                    .validate()
                    .context("Host produced invalid local IPC frame")?;
                write_local_frontend_frame(
                    &mut writer,
                    &frame,
                    FRONTEND_WRITE_TIMEOUT,
                )
                .await?;
                if matches!(frame, LocalHostFrame::Registered { .. }) {
                    tracing::info!(target: "polar_station_operation", component="Host", event="frontend_registered_sent");
                }
            }
            Ok::<(), anyhow::Error>(())
        }));
        let mut heartbeat = tokio::time::interval_at(
            tokio::time::Instant::now() + FRONTEND_HEARTBEAT_INTERVAL,
            FRONTEND_HEARTBEAT_INTERVAL,
        );
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut expected_pong = None;
        let mut application_state_events = state.application_state.subscribe();
        let mut columbus_subscriber=false;
        let mut session_feed_task: Option<AbortTaskOnDrop<()>> = None;
        let mut extensions = crate::local_extensions::LocalExtensionSession::new(
            state.extensions.clone(), negotiated_extensions.clone(),
            frontend_id.clone(), registration_id.clone(), Some(peer_uid),
        ).with_event_sender(extension_event_sender);
        let extension_lifetime = extensions.lifetime();
        let mut reading = Box::pin(local_ipc::read_json_frame::<_, polar_station_protocol::DesktopWireFrame<LocalClientFrame>>(&mut reader));
        loop {
            tokio::select! {
                _ = extension_lifetime.cancelled() => {
                    anyhow::bail!("extension event stream closed; a fresh snapshot is required");
                }
                completion = extensions.next_response(), if !extensions.is_empty() => {
                    if let Some(response) = completion? {
                        if state.frontends.registrations.lock().await.get(&frontend_id)
                            .is_none_or(|entry| entry.registration_id != registration_id) {
                            anyhow::bail!("extension completion belongs to a retired frontend registration");
                        }
                        sender.try_send(LocalHostFrame::ExtensionResponse { response })
                            .context("extension response queue is full or closed")?;
                    }
                }
                event = application_state_events.recv(), if supports_application_state_events => {
                    match event {
                        Ok(frame) => {
                            if let LocalHostFrame::ApplicationStateChanged {api,..} = &frame {
                                if !negotiated_controls.permits(*api) || (*api==ApplicationStateApiV1::ColumbusV1 && !columbus_subscriber) {continue;}
                            }
                            frame.validate().context("Host produced invalid application-state frame")?;
                            sender.try_send(frame)
                                .context("frontend outbound queue is full or closed")?;
                        }
                        Err(_) => break,
                    }
                }
                result = &mut writer_task.0 => {
                    result.context("local frontend writer task failed")??;
                    break;
                }
                frame = &mut reading => {
                    drop(reading);
                    reading = Box::pin(local_ipc::read_json_frame::<_, polar_station_protocol::DesktopWireFrame<LocalClientFrame>>(&mut reader));
                    let Some(wire) = frame? else {
                        break;
                    };
                    let polar_station_protocol::DesktopWireFrame { frame, attempt, deadline_unix_ms } = wire;
                    frame.validate().context("frontend sent invalid local IPC frame")?;
                    anyhow::ensure!(state.frontends.is_active(&frontend_id, &registration_id).await, "retired desktop registration");
                    match frame {
                        LocalClientFrame::Register { .. } => {
                            anyhow::bail!("frontend attempted to register twice");
                        }
                        LocalClientFrame::Request { request } => {
                            let request_state = state.clone();
                            let response_sender = replies.clone();
                            let principal = format!("frontend:{frontend_id}");
                            tokio::spawn(async move {
                                let response = process_request(
                                    &request_state,
                                    &principal,
                                    if platform == HostPlatform::Linux {
                                        ClientPolicy::DesktopSanitized
                                    } else {
                                        ClientPolicy::DesktopFull
                                    },
                                    request,
                                ).await;
                                let reply = polar_station_protocol::DesktopWireFrame { attempt, deadline_unix_ms: None, frame: LocalHostFrame::Response { response } };
                                if !matches!(tokio::time::timeout(FRONTEND_WRITE_TIMEOUT, response_sender.send(polar_station_protocol::DesktopWireEvent::Frame(Box::new(reply)))).await, Ok(Ok(()))) {
                                    tracing::warn!(target:"polar_station_operation", ?attempt, "Host reply delivery failed");
                                }
                            });
                        }
                        LocalClientFrame::ApplicationRequest { request } => {
                            columbus_subscriber |= matches!(&request,ClientApplicationMessage::ColumbusV1(_));
                            if (matches!(&request,ClientApplicationMessage::NotificationV1(_)) && !negotiated_controls.permits(ApplicationStateApiV1::NotificationV1))
                                || (matches!(&request,ClientApplicationMessage::CodexV1(_)) && !negotiated_controls.permits(ApplicationStateApiV1::CodexV1)) {
                                anyhow::bail!("notification API was not negotiated");
                            }
                            let request_state = state.clone();
                            let response_sender = replies.clone();
                            let principal = format!("frontend:{frontend_id}");
                            tokio::spawn(async move {
                                let progress = response_sender.clone();
                                let report = move |stage: &'static str| {
                                    if let Some(request_progress) = attempt {
                                        let _ = progress.try_send(polar_station_protocol::DesktopWireEvent::Progress {request_progress,stage:stage.into()});
                                    }
                                };
                                let mut response = crate::host::control_center_service::with_desktop_deadline(deadline_unix_ms, report, process_application_request(
                                    &request_state,
                                    &principal,
                                    if platform == HostPlatform::Linux {
                                        ClientPolicy::DesktopSanitized
                                    } else {
                                        ClientPolicy::DesktopFull
                                    },
                                    trusted_private_key_client,
                                    Some(negotiated_controls),
                                    request,
                                )).await;
                                if let HostApplicationMessage::ControlCenterV1(control) = &mut response {
                                    control.adapt_ssh_onboarding(ssh_onboarding);
                                    control.adapt_ssh_address_lists(ssh_address_lists);
                                }
                                let reply = polar_station_protocol::DesktopWireFrame { attempt, deadline_unix_ms: None, frame: LocalHostFrame::ApplicationResponse { response } };
                                if !matches!(tokio::time::timeout(FRONTEND_WRITE_TIMEOUT, response_sender.send(polar_station_protocol::DesktopWireEvent::Frame(Box::new(reply)))).await, Ok(Ok(()))) {
                                    tracing::warn!(target:"polar_station_operation", ?attempt, "Host reply delivery failed");
                                }
                            });
                        }
                        LocalClientFrame::ExtensionRequest { request } => {
                            if state.frontends.registrations.lock().await.get(&frontend_id)
                                .is_none_or(|entry| entry.registration_id != registration_id) {
                                anyhow::bail!("extension request belongs to a retired frontend registration");
                            }
                            if let Some(response) = extensions.submit(request)? {
                                sender.try_send(LocalHostFrame::ExtensionResponse { response })
                                    .context("extension response queue is full or closed")?;
                            }
                        }
                        LocalClientFrame::ExtensionCancel { request } => {
                            let response = extensions.cancel(request)?;
                            sender.try_send(LocalHostFrame::ExtensionResponse { response })
                                .context("extension cancellation response queue is full or closed")?;
                        }
                        LocalClientFrame::SubscribeSessionFeed {
                            known_epoch,
                            after_revision,
                        } => {
                            if !supports_session_feed {
                                anyhow::bail!("frontend subscribed without negotiating Session feed v1");
                            }
                            if let Some(task) = session_feed_task.take() {
                                drop(task);
                            }
                            session_feed_task = Some(AbortTaskOnDrop(
                                spawn_session_feed_forwarder(
                                state.sessions.clone(),
                                sender.clone(),
                                known_epoch,
                                after_revision,
                                )
                            ));
                        }
                        LocalClientFrame::TerminalBridge { .. } | LocalClientFrame::TerminalBridgeV2 { .. }
                        | LocalClientFrame::ToolSetupTerminal { .. } => {
                            anyhow::bail!("terminal bridge upgrade must be the first local IPC frame");
                        }
                        LocalClientFrame::FrontendAck { dispatch_id, result } => {
                            if !state.frontends.complete(&registration_id, &dispatch_id, result).await {
                                anyhow::bail!("frontend acknowledgement is late, duplicate, or mismatched");
                            }
                        }
                        LocalClientFrame::WorkspaceRelayCompleted {
                            dispatch_id,
                            response,
                        } => {
                            if !supports_workspace_relay {
                                anyhow::bail!("frontend completed a Workspace relay without negotiating the capability");
                            }
                            if !state
                                .frontends
                                .complete_workspace_relay(
                                    &registration_id,
                                    &dispatch_id,
                                    response,
                                )
                                .await
                            {
                                anyhow::bail!("Workspace relay completion is late, duplicate, or mismatched");
                            }
                        }
                        LocalClientFrame::Pong { nonce } => {
                            if expected_pong != Some(nonce) {
                                anyhow::bail!("frontend heartbeat nonce does not match");
                            }
                            expected_pong = None;
                        }
                    }
                }
                _ = heartbeat.tick() => {
                    if expected_pong.is_some() {
                        anyhow::bail!("frontend heartbeat timed out");
                    }
                    let nonce = state.frontends.next_id.fetch_add(1, Ordering::Relaxed);
                    expected_pong = Some(nonce);
                    sender.try_send(LocalHostFrame::Ping { nonce })
                        .context("failed to queue frontend heartbeat")?;
                }
            }
        }
        drop(writer_task);
        drop(session_feed_task);
        Ok(())
    }
    .await;
    let owns_principal_cleanup = state
        .frontends
        .unregister(&frontend_id, &registration_id)
        .await;
    if owns_principal_cleanup {
        state
            .control_center
            .remove_principal(&format!("frontend:{frontend_id}"))
            .await;
    }
    match connection_result {
        Err(error) if is_clean_local_frontend_disconnect(&error) => Ok(()),
        result => result,
    }
}

#[cfg(unix)]
async fn write_local_frontend_frame<W>(
    writer: &mut W,
    frame: &(impl serde::Serialize + Sync),
    timeout: Duration,
) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    tokio::time::timeout(timeout, local_ipc::write_json_frame(writer, frame))
        .await
        .context("local frontend frame write timed out")??;
    Ok(())
}

#[cfg(unix)]
async fn serve_terminal_bridge(
    stream: tokio::net::UnixStream,
    state: Arc<AppState>,
    hello: TerminalBridgeHelloV1,
) -> Result<()> {
    serve_terminal_bridge_versioned(stream, state, hello, false, None, None).await
}

async fn serve_terminal_bridge_versioned(
    stream: tokio::net::UnixStream,
    state: Arc<AppState>,
    hello: TerminalBridgeHelloV1,
    control_v2: bool,
    native_channel_id: Option<String>,
    workspace_name: Option<String>,
) -> Result<()> {
    crate::host::terminal_runtime::serve_bridge(
        stream,
        crate::host::terminal_runtime::TerminalServices {
            workspace_name,
            targets: state.targets.clone(),
            ssh_connections: state.ssh_connections.clone(),
            session_lifecycle: state.session_lifecycle.clone(),
            sessions: state.sessions.clone(),
            terminal_consumers: state.terminal_consumers.clone(),
        },
        hello,
        control_v2,
        native_channel_id,
    )
    .await
}



#[cfg(unix)]
fn spawn_session_feed_forwarder(
    registry: SessionRegistry,
    sender: mpsc::Sender<LocalHostFrame>,
    known_epoch: Option<String>,
    after_revision: Option<u64>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut events = registry.subscribe();
        let snapshot = registry.snapshot().await;
        let cursor_is_current = known_epoch.as_deref() == Some(snapshot.epoch.as_str())
            && after_revision == Some(snapshot.revision);
        if !cursor_is_current
            && sender
                .send(LocalHostFrame::SessionFeedSnapshot { snapshot })
                .await
                .is_err()
        {
            return;
        }
        loop {
            let frame = match events.recv().await {
                Ok(event) => LocalHostFrame::SessionFeedEvent { event },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    LocalHostFrame::SessionFeedSnapshot {
                        snapshot: registry.snapshot().await,
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            };
            if sender.send(frame).await.is_err() {
                return;
            }
        }
    })
}

#[cfg(unix)]
fn is_clean_local_frontend_disconnect(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<std::io::Error>()
            .is_some_and(|io_error| {
                matches!(
                    io_error.kind(),
                    std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::ConnectionAborted
                        | std::io::ErrorKind::NotConnected
                )
            })
    })
}

fn random_nonce_base64() -> String {
    let mut nonce = [0_u8; 32];
    OsRng.fill_bytes(&mut nonce);
    STANDARD.encode(nonce)
}

fn random_uuid_v4() -> String {
    let mut bytes = [0_u8; 16];
    OsRng.fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn companion_listener_ready(bound_address: SocketAddr) -> bool {
    !bound_address.ip().is_loopback()
}






