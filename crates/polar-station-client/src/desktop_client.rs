//! Shared generation-fenced desktop control client.
//!
//! This module is the only desktop owner of connection readiness and inbound
//! generation fencing. Native adapters drain typed events and never infer
//! readiness from a physical Unix-socket connection.

use std::{
    collections::VecDeque,
    fs,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::PathBuf,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use anyhow::{bail, Context, Result};
use polar_station_protocol::{
    DesktopSendError, LocalClientFrame, LocalHostFrame, PaneContentRequestV1, PaneContentResponseV1,
    PaneContentResultV1, ProtocolError, PROTOCOL_VERSION,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWrite;
use tokio::sync::{mpsc, watch, Notify};

use crate::desktop_terminal::{ContentPort, DesktopTerminal, DesktopTerminalChannel, DesktopTerminalConfig, TerminalLaunch, TerminalTask};

pub mod backend;
pub mod workspace;
mod preferences;
mod terminal_views;
pub use terminal_views::TerminalView;
mod requests;
pub use requests::RequestFailure;

const IO_TIMEOUT: Duration = Duration::from_secs(8);
const INITIAL_RECONNECT_DELAY: Duration = Duration::from_millis(250);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DesktopClientEvent {
    BackendCompleted {request_id:String,switched:bool,preview:Option<backend::BackendPreview>,error:Option<String>},
    SessionCompleted {request_id:String,value:Option<serde_json::Value>,error:Option<String>},
    RequestFailed { generation: u64, failure: RequestFailure },
    NativeStateCompleted {
        revision: u64,
        document: Option<String>,
        error: Option<String>,
    },
    ContentCompleted {
        response: PaneContentResponseV1,
    },
    Connecting {
        generation: u64,
        attempt: u32,
    },
    Ready {
        generation: u64,
        registration_id: String,
        host_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        host_control_versions: Option<polar_station_protocol::HostControlVersionsV1>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        extensions: Vec<polar_station_protocol::LocalExtensionOfferV1>,
    },
    Frame {
        generation: u64,
        frame: Box<LocalHostFrame>,
    },
    Unavailable {
        generation: u64,
        attempt: u32,
        message: String,
        retry_after_ms: u64,
    },
}

/// Pure connection state used by the socket worker and independently tested.
#[derive(Debug)]
pub struct DesktopClientStateMachine {
    generation: u64,
    registered: bool,
    expected_host_id: Option<String>,
    settings_revision: u64,
    backend_settings_revision: u64,
    settings_snapshot: Option<polar_station_protocol::SettingsV1>,
    requests: requests::Requests,
    offered_extensions: Vec<polar_station_protocol::LocalExtensionOfferV1>,
    negotiated_extensions: Vec<polar_station_protocol::LocalExtensionOfferV1>,
    capacity: usize,
    events: VecDeque<DesktopClientEvent>,
    content_events: VecDeque<DesktopClientEvent>,
    request_events: VecDeque<DesktopClientEvent>,
    layout_events: VecDeque<DesktopClientEvent>,
    admissions: workspace::LayoutAdmissions,
}

impl DesktopClientStateMachine {
    pub fn new(capacity: usize) -> Self {
        assert!(
            capacity > 0,
            "desktop client queue capacity must be positive"
        );
        Self {
            generation: 0,
            registered: false,
            expected_host_id: None,
            settings_revision: 0, backend_settings_revision: 0, settings_snapshot: None,
            requests: requests::Requests::default(),
            offered_extensions: Vec::new(),
            negotiated_extensions: Vec::new(),
            capacity,
            events: VecDeque::with_capacity(capacity),
            content_events: VecDeque::with_capacity(capacity),
            request_events: VecDeque::new(),
            layout_events: VecDeque::new(),
            admissions: Default::default(),
        }
    }

    pub fn new_with_extensions(
        capacity: usize, offered: Vec<polar_station_protocol::LocalExtensionOfferV1>,
    ) -> Result<Self> {
        polar_station_protocol::validate_extension_offers(&offered)?;
        let mut state = Self::new(capacity);
        state.offered_extensions = offered;
        Ok(state)
    }

    pub fn validate_outbound_extension(&self, frame: &LocalClientFrame) -> Result<()> {
        let (name, version) = match frame {
            LocalClientFrame::ExtensionRequest { request } => (&request.extension, request.version),
            LocalClientFrame::ExtensionCancel { request } => (&request.extension, request.version),
            _ => return Ok(()),
        };
        if !self.registered { bail!("desktop client is not registered"); }
        let grant = self.negotiated_extensions.iter().find(|g| g.permits(name, version))
            .context("the Host did not negotiate this extension")?;
        if let LocalClientFrame::ExtensionRequest { request } = frame {
            request.validate_with_limit(grant.max_payload_bytes as usize)?;
        }
        Ok(())
    }

    pub fn validate_inbound_extension(&self, frame: &LocalHostFrame) -> Result<()> {
        if let LocalHostFrame::ExtensionEvent { event } = frame {
            if !self.registered { bail!("extension event preceded registration"); }
            let grant = self.negotiated_extensions.iter()
                .find(|g| g.permits(&event.extension, event.version))
                .context("Host sent an unnegotiated extension event")?;
            event.validate_with_limit(grant.max_payload_bytes as usize)?;
        }
        if let LocalHostFrame::ExtensionResponse { response } = frame {
            if !self.registered { bail!("extension response preceded registration"); }
            let grant = self.negotiated_extensions.iter()
                .find(|g| g.permits(&response.extension, response.version))
                .context("Host sent an unnegotiated extension response")?;
            response.validate_with_limit(grant.max_payload_bytes as usize)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn begin_connection(&mut self, attempt: u32) -> u64 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.registered = false;
        self.requests = requests::Requests::default();
        self.negotiated_extensions.clear();
        self.events.clear();
        let generation = self.generation;
        let _ = self.push(DesktopClientEvent::Connecting {
            generation,
            attempt,
        });
        generation
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.registered
    }

    #[must_use]
    pub fn current_generation(&self) -> u64 {
        self.generation
    }

    #[must_use]
    pub fn accept_host_frame(&mut self, generation: u64, frame: LocalHostFrame) -> bool {
        if generation != self.generation {
            return false;
        }
        match frame {
            LocalHostFrame::Registered {
                registration_id,
                protocol_version,
                host_id,
                host_control_versions,
                extensions,
            } if !self.registered && protocol_version == PROTOCOL_VERSION => {
                if self.expected_host_id.as_ref().is_some_and(|expected|expected!=&host_id) {return false;}
                if polar_station_protocol::validate_extension_ack(&self.offered_extensions, &extensions).is_err() {
                    return false;
                }
                let negotiated = extensions.clone();
                let accepted = self.push(DesktopClientEvent::Ready {
                    generation,
                    registration_id,
                    host_id,
                    host_control_versions,
                    extensions,
                });
                if accepted {
                    self.registered = true;
                    self.negotiated_extensions = negotiated;
                }
                accepted
            }
            LocalHostFrame::Registered { .. } => false,
            frame if self.registered => {
                if self.validate_inbound_extension(&frame).is_err() { return false; }
                self.push(DesktopClientEvent::Frame { generation, frame: Box::new(frame) })
            },
            _ => false,
        }
    }

    pub fn connection_unavailable(
        &mut self,
        generation: u64,
        attempt: u32,
        message: impl Into<String>,
        retry_after: Duration,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        self.registered = false;
        self.negotiated_extensions.clear();
        self.events.clear();
        let message = message.into();
        for failure in self.requests.disconnect(&message) {
            let _ = self.push(DesktopClientEvent::RequestFailed { generation, failure });
        }
        self.push(DesktopClientEvent::Unavailable {
            generation,
            attempt,
            message,
            retry_after_ms: duration_millis(retry_after),
        })
    }

    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.events.len() + self.content_events.len() + self.request_events.len() + self.layout_events.len()
    }

    pub fn pop_event(&mut self) -> Option<DesktopClientEvent> {
        if let Some(event) = self.layout_events.pop_front() {
            if let DesktopClientEvent::NativeStateCompleted { revision, .. } = &event {
                self.admissions.release(*revision);
            }
            return Some(event);
        }
        self.request_events.pop_front().or_else(|| self.content_events
            .pop_front())
            .or_else(|| self.events.pop_front())
    }

    fn push(&mut self, event: DesktopClientEvent) -> bool {
        if matches!(&event, DesktopClientEvent::RequestFailed { .. }) || matches!(&event,
            DesktopClientEvent::Frame { frame, .. } if matches!(frame.as_ref(), LocalHostFrame::Response { .. } | LocalHostFrame::ApplicationResponse { .. })) {
            if self.request_events.len() >= requests::LIMIT { return false; }
            self.request_events.push_back(event);
            return true;
        }
        if self.events.len() == self.capacity {
            return false;
        }
        self.events.push_back(event);
        true
    }

    fn replace_with_unavailable(
        &mut self,
        generation: u64,
        attempt: u32,
        message: String,
        retry_after: Duration,
    ) {
        if generation != self.generation {
            return;
        }
        self.registered = false;
        self.negotiated_extensions.clear();
        self.events.clear();
        for failure in self.requests.disconnect(&message) {
            let _ = self.push(DesktopClientEvent::RequestFailed { generation, failure });
        }
        let _ = self.push(DesktopClientEvent::Unavailable {
            generation,
            attempt,
            message,
            retry_after_ms: duration_millis(retry_after),
        });
    }
}

fn duration_millis(value: Duration) -> u64 {
    u64::try_from(value.as_millis()).unwrap_or(u64::MAX)
}

fn default_event_capacity() -> usize {
    256
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DesktopClientConfig {
    #[serde(default)]
    pub client_state_path: Option<PathBuf>,
    pub socket_path: PathBuf,
    pub registration: LocalClientFrame,
    #[serde(default = "default_event_capacity")]
    pub event_capacity: usize,
}

fn validate_backend_path(path: &std::path::Path) -> Result<()> {
    anyhow::ensure!(
        path.is_absolute() && path.as_os_str().len() < 4096,
        "Select an absolute local Unix socket path"
    );
    Ok(())
}

impl DesktopClientConfig {
    pub fn validate(&self) -> Result<()> {
        if self.client_state_path.as_ref().is_some_and(|p|!p.is_absolute() || p.file_name().is_none_or(|n|n!="client-preferences.json")) {bail!("Invalid client preference path");}
        validate_backend_path(&self.socket_path)?;
        if self.event_capacity == 0 || self.event_capacity > 4096 {
            bail!("desktop client event capacity must be between 1 and 4096");
        }
        self.registration
            .validate()
            .context("invalid desktop registration")?;
        if !matches!(self.registration, LocalClientFrame::Register { .. }) {
            bail!("desktop client registration must be a register frame");
        }
        Ok(())
    }
}

type Wake = Arc<dyn Fn() + Send + Sync + 'static>;

/// Content I/O contains only an opaque channel and its requested Session.
/// It is independent of Host registration and never changes Session existence.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopContentRequest {
    /// An empty path explicitly selects the in-process content channel. No
    /// socket lookup or fallback is performed for that route.
    pub socket_path: PathBuf,
    pub request: PaneContentRequestV1,
}

/// Background control client shared by the macOS and Linux presentation
/// adapters. Starting it is idempotent; it owns exactly one reconnect worker.
/// Native-only persistence job; never sent to the Host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopLayoutRequest {
    pub path: PathBuf,
    pub revision: u64,
    #[serde(default)]
    pub command: Option<String>,
}

enum DesktopWorkerRequest {
    Preferences(preferences::Change),
    Backend(backend::BackendRequest),
    Session(crate::station_input_client::DesktopSessionRequest, PathBuf),
    Content(DesktopContentRequest),
    Terminal {
        task: Box<TerminalTask>,
        port: Option<(DesktopTerminalChannel, ContentPort)>,
        host_socket: Option<PathBuf>,
    },
}

pub struct DesktopClient {
    direct: Arc<DirectContentPorts>,
    backend: Arc<Mutex<backend::BackendState>>,
    config: DesktopClientConfig,
    state: Arc<Mutex<DesktopClientStateMachine>>,
    wake: Wake,
    outbound: Option<mpsc::Sender<(u64, Option<u64>, LocalClientFrame)>>,
    content: Option<mpsc::Sender<DesktopWorkerRequest>>,
    layout: Option<mpsc::Sender<DesktopLayoutRequest>>,
    pub workspace: Arc<Mutex<workspace::WorkspaceFeed>>,
    content_drained: Arc<Notify>,
    retry: Option<mpsc::Sender<()>>,
    stop: Option<watch::Sender<bool>>,
    worker: Option<thread::JoinHandle<()>>,
}

impl DesktopClient {
    pub fn new(
        mut config: DesktopClientConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self> {
        crate::operation_trace::init();
        tracing::info!(target: "polar_station_operation", component="Desktop", event="desktop_client_created");
        config.validate()?;
        if let LocalClientFrame::Register { frontend_instance_id, host_control_versions, .. } = &mut config.registration {
            let versions = host_control_versions.get_or_insert_default();
            if versions.desktop.is_some_and(|v| v != polar_station_protocol::DESKTOP_CONTROL_CONTRACT_VERSION) {
                bail!("Desktop registration version differs from the running client");
            }
            versions.desktop = Some(polar_station_protocol::DESKTOP_CONTROL_CONTRACT_VERSION);
            *frontend_instance_id = Some(polar_identity::generation::new_uuid_v4().to_string());
        }
        let mut backend=backend::BackendState::new(config.socket_path.clone());
        backend.initialized=config.client_state_path.is_none();
        Ok(Self {
            direct: Arc::default(),
            backend: Arc::new(Mutex::new(backend)),
            state: Arc::new(Mutex::new(DesktopClientStateMachine::new_with_extensions(
                config.event_capacity,
                match &config.registration {
                    LocalClientFrame::Register { extensions, .. } => extensions.clone(),
                    _ => Vec::new(), // Config validation above rejects this case.
                },
            )?)),
            config,
            wake: Arc::new(wake),
            outbound: None,
            content: None,
            layout: None,
            workspace: Default::default(),
            content_drained: Arc::new(Notify::new()),
            retry: None,
            stop: None,
            worker: None,
        })
    }

    pub fn start(&mut self) -> Result<()> {
        if self.worker.is_some() {
            return Ok(());
        }
        let (outbound, outbound_rx) = mpsc::channel(64);
        let (content, content_rx) = mpsc::channel(64);
        let (layout, layout_rx) = mpsc::channel(64);
        let (retry, retry_rx) = mpsc::channel(1);
        let (stop, stop_rx) = watch::channel(false);
        let config = self.config.clone();
        let state = Arc::clone(&self.state);
        let wake = Arc::clone(&self.wake);
        let content_drained = self.content_drained.clone();
        let backend = self.backend.clone();
        let backend_retry = retry.clone();
        let direct = self.direct.clone();
        let worker_content=content.clone();
        let instance = match &config.registration {LocalClientFrame::Register {frontend_instance_id,..}=>frontend_instance_id.clone().unwrap_or_default(),_=>String::new()};
        let worker = thread::Builder::new()
            .name("polar-station-desktop-client".to_owned())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(async {
                        match preferences::load(config.client_state_path.clone()).await {
                            Ok(saved)=>{
                                let mut backend=backend.lock().unwrap_or_else(|v|v.into_inner());
                                if let Some(endpoint)=&saved.selected_backend {backend.endpoint=endpoint.clone();}
                                backend.preferences=saved;backend.initialized=true;
                            },
                            Err(error)=>{
                                state.lock().unwrap_or_else(|v|v.into_inner()).content_events.push_back(DesktopClientEvent::BackendCompleted {request_id:"client-preferences".into(),switched:false,preview:None,error:Some(format!("Cannot read saved client preferences: {error}"))});
                                wake();return;
                            }
                        }
                        // Both lanes run on the existing one desktop thread.
                        // A stalled content endpoint cannot block Host events.
                        tokio::join!(
                            run_content_worker(
                                direct, content_rx, layout_rx,
                                state.clone(),
                                wake.clone(),
                                content_drained,
                                backend.clone(), backend_retry, instance, config.client_state_path.clone(),
                                stop_rx.clone()
                            ),
                            run_worker(config, backend, state, wake, outbound_rx, retry_rx, stop_rx,worker_content),
                        );
                    }),
                    Err(error) => {
                        let mut state = state.lock().unwrap_or_else(|value| value.into_inner());
                        let generation = state.current_generation();
                        state.replace_with_unavailable(
                            generation,
                            0,
                            format!("desktop client runtime failed: {error}"),
                            Duration::ZERO,
                        );
                        wake();
                    }
                }
            })
            .context("failed to start desktop client thread")?;
        self.outbound = Some(outbound);
        self.content = Some(content);
        self.layout = Some(layout);
        self.retry = Some(retry);
        self.stop = Some(stop);
        self.worker = Some(worker);
        Ok(())
    }

    pub fn try_send(&self, frame: LocalClientFrame) -> Result<()> {
        self.try_send_detailed(frame).map_err(Into::into)
    }

    pub fn try_send_detailed(&self, frame: LocalClientFrame) -> std::result::Result<(), DesktopSendError> {
        let operation = match &frame {
            LocalClientFrame::ExtensionRequest { .. } => "extension_request",
            LocalClientFrame::ExtensionCancel { .. } => "extension_cancel",
            LocalClientFrame::ApplicationRequest { .. } => "application_request",
            _ => "control",
        };
        self.admit_outbound(frame).inspect_err(|reason| {
            let generation = self.state.lock().unwrap_or_else(|value| value.into_inner()).current_generation();
            tracing::warn!(target: "polar_station_operation", component="Desktop", event="request_rejected", operation, generation, reason=?reason);
        })
    }

    fn admit_outbound(&self, mut frame: LocalClientFrame) -> std::result::Result<(), DesktopSendError> {
        frame.validate().map_err(|_| DesktopSendError::InvalidRequest)?;
        if matches!(frame, LocalClientFrame::Register { .. }) {
            return Err(DesktopSendError::InvalidRequest);
        }
        if self.backend.lock().unwrap_or_else(|v|v.into_inner()).switching {return Err(DesktopSendError::NotReady);}
        let Some(outbound) = &self.outbound else {
            return Err(DesktopSendError::Unavailable);
        };
        let mut state = self.state.lock().unwrap_or_else(|value| value.into_inner());
        if !state.is_ready() { return Err(DesktopSendError::NotReady); }
        let extension = match &frame {
            LocalClientFrame::ExtensionRequest { request } => Some((&request.extension, request.version)),
            LocalClientFrame::ExtensionCancel { request } => Some((&request.extension, request.version)),
            _ => None,
        };
        if let Some((name, version)) = extension {
            if !state.negotiated_extensions.iter().any(|g| g.permits(name, version)) {
                return Err(DesktopSendError::Unsupported);
            }
        }
        state.validate_outbound_extension(&frame).map_err(|_| DesktopSendError::InvalidRequest)?;
        if state.requests.len() + state.request_events.len() >= requests::LIMIT { return Err(DesktopSendError::QueueFull); }
        if self.config.client_state_path.is_some() {
            if let LocalClientFrame::ApplicationRequest {request:polar_station_protocol::ClientApplicationMessage::SettingsV1(request)}=&mut frame {
                if let Some(expected)=request.expected_revision {
                    if expected!=state.settings_revision {return Err(DesktopSendError::InvalidRequest);}
                    if matches!(request.command,polar_station_protocol::SettingsCommandV1::UpdateAppearance {..} | polar_station_protocol::SettingsCommandV1::PatchAppearance {..}) {
                        let local=request.as_ref().clone();
                        let id=state.requests.admit(&frame,tokio::time::Instant::now())?;
                        let result=self.content.as_ref().ok_or(DesktopSendError::Unavailable)?
                            .try_send(DesktopWorkerRequest::Preferences(preferences::Change::Appearance(local, state.requests.ticket(&frame).expect("admitted settings request").0))).map_err(|_|DesktopSendError::QueueFull);
                        if result.is_err(){if let Some(id)=id{state.requests.rollback(&id);}}
                        return result;
                    }
                    request.expected_revision=Some(state.backend_settings_revision);
                }
            }
        }
        let id = state.requests.admit(&frame, tokio::time::Instant::now())?;
        let generation = state.current_generation();
        let result = outbound.try_send((generation, state.requests.ticket(&frame).map(|(seq,_)| seq), frame)).map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => DesktopSendError::QueueFull,
            mpsc::error::TrySendError::Closed(_) => DesktopSendError::Unavailable,
        });
        if result.is_err() { if let Some(id) = id { state.requests.rollback(&id); } }
        result
    }

    pub fn cancel_request(&self, generation: u64, request_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|value| value.into_inner());
        if state.current_generation() != generation { return; }
        if let Some(failure) = state.requests.cancel(request_id) {
            if !state.push(DesktopClientEvent::RequestFailed { generation, failure }) {
                state.replace_with_unavailable(generation, 1, "Request completion lane overflow".into(), INITIAL_RECONNECT_DELAY);
            }
            drop(state);
            (self.wake)();
        }
    }

    pub fn pop_event(&self) -> Option<DesktopClientEvent> {
        let event = self
            .state
            .lock()
            .unwrap_or_else(|value| value.into_inner())
            .pop_event();
        if let Some(event) = &event {
            self.workspace.lock().unwrap_or_else(|e| e.into_inner()).accept(event);
            self.content_drained.notify_one();
        }
        event
    }

    pub fn try_send_content(&self, request: DesktopContentRequest) -> Result<()> {
        let backend=self.backend.lock().unwrap_or_else(|v|v.into_inner());
        anyhow::ensure!((!backend.switching && !backend.transitioning) || matches!(request.request.command,polar_station_protocol::PaneContentCommandV1::Retire | polar_station_protocol::PaneContentCommandV1::UnobserveRecovery),"Backend switch is in progress; terminal operation was not sent");
        request
            .request
            .validate()
            .context("invalid content request")?;
        self.content
            .as_ref()
            .context("desktop client is not started")?
            .try_send(DesktopWorkerRequest::Content(request))
            .map_err(|_| anyhow::anyhow!("content queue is busy"))
    }

    pub fn try_session(&self, request: crate::station_input_client::DesktopSessionRequest) -> Result<()> {
        let backend=self.backend.lock().unwrap_or_else(|v|v.into_inner());
        anyhow::ensure!(backend.initialized && !backend.switching && !backend.transitioning,"Backend switch is in progress; input was not sent");
        polar_station_protocol::validate_stable_identifier(&request.request_id,"session operation")?;
        self.content.as_ref().context("desktop client is not started")?
            .try_send(DesktopWorkerRequest::Session(request,backend.endpoint.socket_path.clone()))
            .map_err(|_|anyhow::anyhow!("desktop worker is busy"))
    }

    pub fn open_terminal(
        &self,
        config: DesktopTerminalConfig,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<DesktopTerminal> {
        let backend = self.backend.lock().unwrap_or_else(|value| value.into_inner());
        anyhow::ensure!(
            !backend.switching && !backend.transitioning,
            "Selected Host is changing"
        );
        let host_socket = backend.initialized.then(|| backend.endpoint.socket_path.clone());
        let TerminalLaunch { terminal, task, port } =
            TerminalTask::prepare(config, Arc::new(wake))?;
        self.content
            .as_ref()
            .context("desktop client is not started")?
            .try_send(DesktopWorkerRequest::Terminal { task: Box::new(task), port, host_socket })
            .map_err(|_| anyhow::anyhow!("desktop worker is busy"))?;
        Ok(terminal)
    }

    pub fn try_layout(&self, request: DesktopLayoutRequest) -> Result<()> {
        if request.command.is_some() != (request.revision != 0)
            || request.command.as_ref().is_some_and(|value| value.len()>polar_station_workspace::LAYOUT_LIMIT)
            || !request.path.is_absolute()
            || request
                .path
                .file_name()
                .is_none_or(|name| name != "native-layout.json")
        {
            bail!("invalid native state job");
        }
        let sender = self.layout.as_ref().context("desktop client is not started")?;
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let revision = request.revision;
        let size = request.command.as_ref().map_or(0, String::len) + request.path.as_os_str().len();
        if !state.admissions.reserve(revision, size) {
            bail!("native state queue is busy");
        }
        if sender.try_send(request).is_err() {
            state.admissions.release(revision);
            bail!("native state queue is busy");
        }
        Ok(())
    }

    pub fn retry_now(&self) -> Result<()> {
        let Some(retry) = &self.retry else {
            bail!("desktop client is not started");
        };
        match retry.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(())) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(())) => {
                bail!("desktop client retry channel is unavailable")
            }
        }
    }

    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|value| value.into_inner())
            .is_ready()
    }

    #[must_use]
    pub fn generation(&self) -> u64 {
        self.state.lock().unwrap_or_else(|value| value.into_inner()).current_generation()
    }
    pub fn has_pending(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|value| value.into_inner())
            .pending_len()
            > 0
    }

    pub fn stop(&mut self) {
        self.backend.lock().unwrap_or_else(|v|v.into_inner()).transitioning=true;
        self.outbound = None;
        self.content = None;
        self.layout = None;
        self.retry = None;
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(true);
        }
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for DesktopClient {
    fn drop(&mut self) {
        self.stop();
    }
}

fn reject_content_request(request: &PaneContentRequestV1, code: &str, message: &str, state: &Arc<Mutex<DesktopClientStateMachine>>, wake: &Wake) {
    let response = PaneContentResponseV1 { protocol_version: PROTOCOL_VERSION, api: request.api,
        request_id: request.request_id.clone(), channel_id: request.channel_id.clone(),
        channel_generation: request.channel_generation, content_revision: request.content_revision,
        result: PaneContentResultV1::Rejected { error: ProtocolError::new(code, message, false) } };
    state.lock().unwrap_or_else(|v| v.into_inner()).content_events.push_back(DesktopClientEvent::ContentCompleted { response });
    wake();
}

enum ContentWorkerResult {
    Backend {request:backend::BackendRequest,result:Result<backend::BackendPreview>},
    Content {key:(String,u64,u8), revision:u64, response:PaneContentResponseV1},
    Session(DesktopClientEvent),
}

#[derive(Default)]
struct DirectContentPorts {
    views: Mutex<terminal_views::Views>,
    ports: Mutex<std::collections::BTreeMap<DesktopTerminalChannel, ContentPort>>,
    registered: Notify,
}

impl DirectContentPorts {
    async fn wait_for(&self, key: &DesktopTerminalChannel) -> ContentPort {
        loop {
            let registered = self.registered.notified();
            tokio::pin!(registered);
            registered.as_mut().enable();
            if let Some(port) = self.ports.lock().unwrap_or_else(|error| error.into_inner()).get(key).cloned() {
                return port;
            }
            registered.await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_content_worker(
    direct: Arc<DirectContentPorts>,
    mut incoming: mpsc::Receiver<DesktopWorkerRequest>,
    mut layouts: mpsc::Receiver<DesktopLayoutRequest>,
    state: Arc<Mutex<DesktopClientStateMachine>>,
    wake: Wake,
    drained: Arc<Notify>,
    backend: Arc<Mutex<backend::BackendState>>,
    retry: mpsc::Sender<()>,
    instance: String,
    client_state_path: Option<PathBuf>,
    mut stop: watch::Receiver<bool>,
) {
    use std::collections::BTreeMap;
    let mut jobs = tokio::task::JoinSet::new();
    let mut terminals = tokio::task::JoinSet::new();

    let mut directory_notifications = crate::local_ipc::socket_readiness::DirectoryNotifications::default();
    let mut persistence = tokio::task::JoinSet::new();
    let layout = Arc::new(Mutex::new(crate::native_state_file::LayoutFile::default()));
    let native_job = |job| {
        let layout = Arc::clone(&layout);
        let state = Arc::clone(&state);
        let wake = Arc::clone(&wake);
        move || {
            let job: DesktopLayoutRequest = job;
            let revision = job.revision;
            let result = std::panic::catch_unwind(|| native_state_io(job, &layout))
                .unwrap_or_else(|_| DesktopClientEvent::NativeStateCompleted {
                    revision, document: None, error: Some("Workspace worker failed".into()),
                });
            state.lock().unwrap_or_else(|v| v.into_inner()).layout_events.push_back(result);
            wake();
        }
    };
    let mut current = BTreeMap::<(String, u64, u8), (u64, tokio::task::AbortHandle, Option<PaneContentRequestV1>)>::new();
    loop {
        // Do not lose a completion when the renderer is temporarily behind.
        // Stop is still serviced; bounded admitted jobs retain their result.
        let room = {
            let state = state.lock().unwrap_or_else(|v| v.into_inner());
            state.content_events.len() < state.capacity
        };
        tokio::select! {
            _ = stop.changed() => break,
            Some(job) = layouts.recv(), if persistence.is_empty() => {
                persistence.spawn_blocking(native_job(job));
            }
            value = incoming.recv(), if room => {
                let Some(value) = value else { break; };
                let job = match value {
                    DesktopWorkerRequest::Preferences(change) => {
                        preferences::save(change,client_state_path.clone(),&backend,&state,&wake).await;
                        continue;
                    },
                    DesktopWorkerRequest::Backend(request) => {
                        let destination = {
                            let backend=backend.lock().unwrap_or_else(|v|v.into_inner());
                            match &request.command {
                                backend::BackendCommand::Inspect {socket_path,sources}=>Some((socket_path.clone(),sources.clone())),
                                backend::BackendCommand::Switch {preview_id}=>backend.preview.as_ref().filter(|p| &p.preview_id==preview_id).map(|p|(p.socket_path.clone(),p.sources.clone())),
                            }
                        };
                        let instance=instance.clone();
                        jobs.spawn(async move {
                            let result=match destination {Some((path,sources))=>backend::inspect(path,instance,request.request_id.clone(),sources).await,None=>Err(anyhow::anyhow!("Preview the selected backend again"))};
                            ContentWorkerResult::Backend {request,result}
                        });
                        continue;
                    },
                    DesktopWorkerRequest::Content(job) => job,
                    DesktopWorkerRequest::Terminal { task, port, host_socket } => {
                        let key = if let Some((key, port)) = port {
                            let mut ports = direct.ports.lock().unwrap_or_else(|error| error.into_inner());
                            if ports.contains_key(&key) { continue; }
                            ports.insert(key.clone(), port);
                            direct.registered.notify_waiters();
                            Some(key)
                        } else { None };
                        // Cold surfaces can enqueue before preferences finish
                        // loading. The worker starts with the persisted Host.
                        let host_socket = host_socket.unwrap_or_else(|| backend.lock()
                            .unwrap_or_else(|error| error.into_inner()).endpoint.socket_path.clone());
                        terminals.spawn(async move { task.run(host_socket).await; key });
                        continue;
                    },
                    DesktopWorkerRequest::Session(job,host_socket) => {
                        if jobs.len() >= 64 {
                            state.lock().unwrap_or_else(|v|v.into_inner()).content_events.push_back(DesktopClientEvent::SessionCompleted {
                                request_id:job.request_id,value:None,error:Some("Desktop worker capacity reached; operation not sent".into())});
                            wake();
                        } else {
                            jobs.spawn(async move {ContentWorkerResult::Session(crate::station_input_client::execute(job,host_socket).await)});
                        }
                        continue;
                    },
                };
                use polar_station_protocol::PaneContentCommandV1 as C;
                if matches!(job.request.command, C::UnobserveRecovery) {
                    if let Some((_, task, _)) = current.remove(&(job.request.channel_id.clone(), job.request.channel_generation, 1)) { task.abort(); }
                    continue;
                }
                let lane = match job.request.command { C::ObserveRecovery => 1, C::ProbeRecovery | C::Recover { .. } => 2, C::DismissRecovery => 3, C::Focus { .. } | C::TerminalControl { .. } => 4, _ => 0 };
                let key = (job.request.channel_id.clone(), job.request.channel_generation, lane);
                if matches!(job.request.command, C::Retire) {
                    if let Some((_, task, _)) = current.remove(&(key.0.clone(), key.1, 1)) { task.abort(); }
                }
                let revision = match job.request.command { C::Focus { sequence, .. } | C::TerminalControl { sequence, .. } => sequence, _ => job.request.content_revision };
                if let Some((previous_revision, handle, previous_request)) = current.get(&key) {
                    if revision <= *previous_revision {
                        if lane == 0 { reject_content_request(&job.request, "stale_content_request", "A newer terminal binding already exists. This request was not sent.", &state, &wake); }
                        continue;
                    }
                    handle.abort();
                    if let Some(request) = previous_request {
                        reject_content_request(request, "content_outcome_unknown", "A newer terminal binding superseded this request. The earlier operation may have completed; inspect the current binding before retrying.", &state, &wake);
                    }
                }
                if current.len() >= 64 && !current.contains_key(&key) {
                    let response = PaneContentResponseV1 {
                        protocol_version: PROTOCOL_VERSION, api: job.request.api,
                        request_id: job.request.request_id, channel_id: job.request.channel_id,
                        channel_generation: job.request.channel_generation, content_revision: revision,
                        result: PaneContentResultV1::Rejected { error: polar_station_protocol::ProtocolError::new(
                            "content_capacity", "The terminal control queue is full. Retry this operation.", true) },
                    };
                    state.lock().unwrap_or_else(|v| v.into_inner()).content_events.push_back(DesktopClientEvent::ContentCompleted { response });
                    wake();
                    continue;
                }
                let return_key = key.clone();
                let receipt = (lane == 0).then(|| job.request.clone());
                let watch_state = state.clone();
                let watch_wake = wake.clone();
                let watch_drained = drained.clone();
                let direct_route = job.socket_path.as_os_str().is_empty();
                let readiness = if lane == 1 && !direct_route { directory_notifications.subscribe(&job.socket_path).ok() } else { None };
                let direct = Arc::clone(&direct);
                let handle = jobs.spawn(async move {
                    let response = if direct_route {
                        if lane == 1 {
                            observe_direct_content(&job.request, &direct, &watch_state, &watch_wake, &watch_drained).await
                        } else {
                            exchange_direct_content(&job.request, &direct).await
                        }
                    } else if lane == 1 {
                        observe_content_recovery(&job, watch_state, watch_wake, watch_drained, readiness).await
                    } else {
                        exchange_content(&job).await
                    };
                    ContentWorkerResult::Content {key:return_key, revision, response}
                });
                current.insert(key, (revision, handle, receipt));
            }
            Some(result) = jobs.join_next(), if !jobs.is_empty() && room => {
                match result {
                    Ok(ContentWorkerResult::Backend {request,result}) => {
                        let idle=jobs.len()==current.values().filter(|(_,_,receipt)|receipt.is_none()).count()
                            && current.keys().all(|key|key.2==1) && persistence.is_empty() && layouts.is_empty();
                        let event=backend::finish(request,result,&backend,&state,&retry,idle);
                        if matches!(event,DesktopClientEvent::BackendCompleted {switched:true,..}) {
                            terminals.abort_all();
                            *direct.views.lock().unwrap_or_else(|e| e.into_inner()) = Default::default();
                            direct.ports.lock().unwrap_or_else(|error| error.into_inner()).clear();
                            for (_,handle,_) in current.values() {handle.abort();}
                            current.clear();
                            state.lock().unwrap_or_else(|v|v.into_inner()).content_events.retain(|e|!matches!(e,DesktopClientEvent::ContentCompleted {..}));
                        }
                        state.lock().unwrap_or_else(|v|v.into_inner()).content_events.push_back(event);
                        wake();
                    },
                    Ok(ContentWorkerResult::Session(event)) => {
                        state.lock().unwrap_or_else(|v|v.into_inner()).content_events.push_back(event);
                        wake();
                    }
                    Ok(ContentWorkerResult::Content {key, revision, response}) => {
                    if current.get(&key).is_some_and(|(latest, _, _)| *latest == revision) {
                        current.remove(&key);
                        state.lock().unwrap_or_else(|v| v.into_inner()).content_events
                            .push_back(DesktopClientEvent::ContentCompleted { response });
                        wake();
                    }
                    }
                    Err(_) => {},
                }
            }
            _ = persistence.join_next(), if !persistence.is_empty() => {}
            _ = drained.notified(), if !room => {},
            result = terminals.join_next(), if !terminals.is_empty() => {
                if let Some(Ok(Some(key))) = result {
                    direct.ports.lock().unwrap_or_else(|error| error.into_inner()).remove(&key);
                }
            },
        }
    }
    drop(terminals);
    // Drain every already-admitted command on shutdown in admission order.
    // Each accepted transaction retains its completion. Content jobs are cancelled rather than touching Sessions.
    while let Ok(request) = incoming.try_recv() {
        if let DesktopWorkerRequest::Preferences(change) = request {
            preferences::save(change, client_state_path.clone(), &backend, &state, &wake).await;
        }
    }
    jobs.abort_all();
    while jobs.join_next().await.is_some() {}
    // Finish the current edit before draining the bounded layout channel. No disk
    // work runs on a native UI thread or blocks the Host control lane.
    while persistence.join_next().await.is_some() {}
    layouts.close();
    while let Ok(job) = layouts.try_recv() {
        let _ = tokio::task::spawn_blocking(native_job(job)).await;
    }
}

fn native_state_io(
    job: DesktopLayoutRequest,
    layout: &Mutex<crate::native_state_file::LayoutFile>,
) -> DesktopClientEvent {
    let mut file = layout.lock().unwrap_or_else(|v| v.into_inner());
    let result = match job.command {
        Some(command) => file.apply(&job.path,&command,polar_station_workspace::LayoutFormat::Linux).map(Some),
        None => file.load(&job.path),
    };
    match result {
        Ok(document) => DesktopClientEvent::NativeStateCompleted {
            revision: job.revision,
            document,
            error: None,
        },
        Err(_) => DesktopClientEvent::NativeStateCompleted {
            revision: job.revision,
            document: None,
            error: Some("Native layout persistence failed; tmux Sessions are unchanged".into()),
        },
    }
}

/// Long-lived read subscription on the existing content endpoint. Intermediate
/// projections coalesce by channel; terminal bytes never enter this lane.
async fn publish_recovery_event(
    response: PaneContentResponseV1,
    state: &Arc<Mutex<DesktopClientStateMachine>>,
    wake: &Wake,
    drained: &Notify,
) {
    loop {
        let notified = drained.notified();
        {
            let mut state = state.lock().unwrap_or_else(|v| v.into_inner());
            state.content_events.retain(|event| !matches!(event, DesktopClientEvent::ContentCompleted { response: previous }
                if previous.channel_id == response.channel_id && previous.channel_generation == response.channel_generation
                && matches!(previous.result, PaneContentResultV1::Recovery { .. })));
            if state.content_events.len() < state.capacity {
                state
                    .content_events
                    .push_back(DesktopClientEvent::ContentCompleted { response });
                drop(state);
                wake();
                return;
            }
        }
        notified.await;
    }
}

async fn observe_direct_content(
    request: &PaneContentRequestV1,
    direct: &DirectContentPorts,
    state: &Arc<Mutex<DesktopClientStateMachine>>,
    wake: &Wake,
    drained: &Notify,
) -> PaneContentResponseV1 {
    use crate::terminal_content::recovery_response;
    let key = DesktopTerminalChannel { id: request.channel_id.clone(), generation: request.channel_generation };
    let owner = direct.views.lock().unwrap_or_else(|e| e.into_inner()).owner(&key);
    let mut view = direct.wait_for(&owner).await.recovery;
    loop {
        let projection = view.borrow_and_update().clone();
        publish_recovery_event(recovery_response(request, projection), state, wake, drained).await;
        if view.changed().await.is_err() {
            return recovery_response(request, view.borrow().clone());
        }
    }
}

async fn exchange_direct_content(
    request: &PaneContentRequestV1,
    direct: &DirectContentPorts,
) -> PaneContentResponseV1 {
    let key = DesktopTerminalChannel { id: request.channel_id.clone(), generation: request.channel_generation };
    let identity = crate::terminal_content::ResponseIdentity::from(request);
    let owner = match direct.views.lock().unwrap_or_else(|e| e.into_inner()).route(&key, &request.command) {
        Ok(Some(owner)) => owner,
        Ok(None) => return identity.detached(),
        Err(_) => return identity.rejected("stale_terminal_view", "Terminal view changed.", false),
    };
    let mut routed = request.clone();
    routed.channel_id.clone_from(&owner.id);
    routed.channel_generation = owner.generation;
    match tokio::time::timeout(IO_TIMEOUT, async {
        direct.wait_for(&owner).await.exchange(routed).await
    }).await {
        Ok(Ok(mut response)) => {
            response.channel_id = key.id;
            response.channel_generation = key.generation;
            response
        },
        _ => crate::terminal_content::ResponseIdentity::from(request).rejected(
            "content_outcome_unknown",
            "The direct terminal operation could not be confirmed. Check the current binding before retrying.",
            true,
        ),
    }
}

async fn observe_content_recovery(
    job: &DesktopContentRequest,
    state: Arc<Mutex<DesktopClientStateMachine>>,
    wake: Wake,
    drained: Arc<Notify>,
    mut readiness: Option<crate::local_ipc::socket_readiness::DirectorySubscription>,
) -> PaneContentResponseV1 {
    let mut delay = INITIAL_RECONNECT_DELAY;
    // Hidden native Tabs may not start their Pane Host for minutes. Arm the
    // existing OS socket notification before attempting the connection; its
    // publication wakes this observer even after the retry budget grew.
    let mut revision = job.request.content_revision;
    loop {
        let mut unavailable = polar_tmux_types::terminal_feedback(
            polar_station_protocol::TerminalRecoveryPhaseV1::StatusUnavailable,
            None,
        );
        unavailable.content_generation = revision;
        let response = PaneContentResponseV1 {
            protocol_version: PROTOCOL_VERSION,
            api: job.request.api,
            request_id: job.request.request_id.clone(),
            channel_id: job.request.channel_id.clone(),
            channel_generation: job.request.channel_generation,
            content_revision: revision,
            result: PaneContentResultV1::Recovery {
                view: Box::new(unavailable),
            },
        };
        publish_recovery_event(response, &state, &wake, &drained).await;
        let result: Result<()> = async {
            tracing::info!(target: "polar_station_operation", component="NativeIPC", event="content_recovery_connect", consumer_id=job.request.channel_id.as_str());
            validate_socket_endpoint(&job.socket_path)?;
            let mut stream = tokio::time::timeout(
                IO_TIMEOUT,
                tokio::net::UnixStream::connect(&job.socket_path),
            )
            .await??;
            tokio::time::timeout(
                IO_TIMEOUT,
                crate::local_ipc::write_json_frame(&mut stream, &job.request),
            )
            .await??;
            tracing::info!(target: "polar_station_operation", component="NativeIPC", event="content_recovery_connected", consumer_id=job.request.channel_id.as_str());
            let mut initial = true;
            loop {
                let read = crate::local_ipc::read_json_frame(&mut stream);
                let mut response: PaneContentResponseV1 = if initial {
                    tokio::time::timeout(IO_TIMEOUT, read).await??
                } else {
                    read.await?
                }
                .context("recovery subscription closed")?;
                initial = false;
                response.validate()?;
                anyhow::ensure!(
                    response.channel_id == job.request.channel_id
                        && response.channel_generation == job.request.channel_generation
                        && response.request_id == job.request.request_id,
                    "recovery response identity mismatch"
                );
                let PaneContentResultV1::Recovery { view } = &mut response.result else {
                    anyhow::bail!("recovery subscription unsupported");
                };
                if response.content_revision < revision {
                    continue;
                }
                revision = response.content_revision;
                view.input_warning = false;
                view.input_warning_message.clear();
                if view.phase == polar_station_protocol::TerminalRecoveryPhaseV1::Hidden {
                    view.visible = false;
                }
                delay = INITIAL_RECONNECT_DELAY;
                publish_recovery_event(response, &state, &wake, &drained).await;
            }
        }
        .await;
        tracing::debug!(
            error = ?result.as_ref().err(),
            channel = job.request.channel_id,
            "terminal status subscription reconnecting"
        );
        // Publish failure before the retry delay; stale Ready must never remain displayed.
        let mut view = polar_tmux_types::terminal_feedback(
            polar_station_protocol::TerminalRecoveryPhaseV1::StatusUnavailable,
            None,
        );
        view.content_generation = revision;
        publish_recovery_event(
            PaneContentResponseV1 {
                protocol_version: PROTOCOL_VERSION,
                api: job.request.api,
                request_id: job.request.request_id.clone(),
                channel_id: job.request.channel_id.clone(),
                channel_generation: job.request.channel_generation,
                content_revision: revision,
                result: PaneContentResultV1::Recovery {
                    view: Box::new(view),
                },
            },
            &state,
            &wake,
            &drained,
        )
        .await;
        if let Some(notification) = &mut readiness {
            if wait_for_content_publication(notification, job, delay)
                .await
                .is_err()
            {
                readiness = None;
                tokio::time::sleep(delay).await;
            }
        } else {
            tokio::time::sleep(delay).await;
        }
        delay = (delay * 2).min(MAX_RECONNECT_DELAY);
    }
}

async fn wait_for_content_publication(
    readiness: &mut crate::local_ipc::socket_readiness::DirectorySubscription,
    job: &DesktopContentRequest,
    delay: Duration,
) -> std::io::Result<()> {
    let deadline = tokio::time::Instant::now() + delay;
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => return Ok(()),
            changed = readiness.changed() => {
                changed?;
                // Directory events can describe another Pane or a non-socket.
                // Preserve the existing exact endpoint ownership/mode checks.
                if validate_socket_endpoint(&job.socket_path).is_ok() {
                    tracing::info!(target: "polar_station_operation", component="NativeIPC", event="content_endpoint_published", consumer_id=job.request.channel_id.as_str());
                    return Ok(());
                }
            }
        }
    }
}

async fn exchange_content(job: &DesktopContentRequest) -> PaneContentResponseV1 {
    let focus = match &job.request.command {
        polar_station_protocol::PaneContentCommandV1::Focus { sequence, focused }
        | polar_station_protocol::PaneContentCommandV1::TerminalControl { sequence, focused, .. } => Some((*sequence, *focused)),
        _ => None,
    };
    let span = if let Some((sequence, focused)) = focus {
        tracing::info_span!(target: "polar_station_operation", "native_focus_exchange", component="NativeIPC", consumer_id=job.request.channel_id.as_str(), sequence, focused, operation_id=format!("{}-{sequence}", job.request.channel_id), outcome="cancelled")
    } else { tracing::Span::none() };
    let exchange = async {
        validate_socket_endpoint(&job.socket_path)?;
        let mut stream = tokio::net::UnixStream::connect(&job.socket_path).await?;
        crate::local_ipc::write_json_frame(&mut stream, &job.request).await?;
        let response: PaneContentResponseV1 = crate::local_ipc::read_json_frame(&mut stream)
            .await?
            .context("content endpoint closed")?;
        response.validate()?;
        anyhow::ensure!(
            response.request_id == job.request.request_id
                && response.channel_id == job.request.channel_id
                && response.channel_generation == job.request.channel_generation
                && response.content_revision == job.request.content_revision,
            "content response identity mismatch"
        );
        Ok::<_, anyhow::Error>(response)
    };
    let result = tokio::time::timeout(IO_TIMEOUT, exchange).await;
    let endpoint_gone = matches!(&result, Ok(Err(error)) if error.downcast_ref::<std::io::Error>()
        .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound));
    let response = match result {
        Ok(Ok(response)) => response,
        _ => PaneContentResponseV1 {
            protocol_version: PROTOCOL_VERSION,
            api: job.request.api,
            request_id: job.request.request_id.clone(),
            channel_id: job.request.channel_id.clone(),
            channel_generation: job.request.channel_generation,
            content_revision: job.request.content_revision,
            result: PaneContentResultV1::Rejected {
                error: if endpoint_gone {
                    ProtocolError::new(
                        "content_endpoint_gone",
                        "The terminal connection has closed; the Session has not been changed.",
                        false,
                    )
                } else {
                    ProtocolError::new(
                        "content_unavailable",
                        "The terminal connection is unavailable. Retry this connection; the Session has not been changed.",
                        true,
                    )
                },
            },
        },
    };
    span.record(
        "outcome",
        if matches!(response.result, PaneContentResultV1::Rejected { .. }) {
            "rejected"
        } else {
            "ok"
        },
    );
    response
}

#[allow(clippy::too_many_arguments)]
async fn run_worker(
    config: DesktopClientConfig,
    backend: Arc<Mutex<backend::BackendState>>,
    state: Arc<Mutex<DesktopClientStateMachine>>,
    wake: Wake,
    mut outbound: mpsc::Receiver<(u64, Option<u64>, LocalClientFrame)>,
    mut retry: mpsc::Receiver<()>,
    mut stop: watch::Receiver<bool>,
    content: mpsc::Sender<DesktopWorkerRequest>,
) {
    let mut reconnect_delay = INITIAL_RECONNECT_DELAY;
    let mut attempt = 0_u32;
    while !*stop.borrow() {
        attempt = attempt.saturating_add(1).max(1);
        let endpoint=backend.lock().unwrap_or_else(|v|v.into_inner()).endpoint.clone();
        let generation = {
            let mut state = state.lock().unwrap_or_else(|value| value.into_inner());
            state.expected_host_id=endpoint.host_id.clone();
            state.begin_connection(attempt)
        };
        wake();
        if let Err(error) = validate_socket_endpoint(&endpoint.socket_path) {
            publish_unavailable(
                &state,
                &wake,
                generation,
                attempt,
                format!("Host unavailable: {error}"),
                reconnect_delay,
            );
            match wait_for_retry(reconnect_delay, &mut retry, &mut stop).await {
                WorkerSignal::Stop => break,
                WorkerSignal::Retry => continue,
                WorkerSignal::Elapsed => {
                    reconnect_delay = (reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
                    continue;
                }
            }
        }
        tracing::info!(target: "polar_station_operation", component="Desktop", event="ipc_connect", generation, attempt);
        let connect = tokio::net::UnixStream::connect(&endpoint.socket_path);
        let stream = tokio::select! {
            _ = stop.changed() => break,
            value = retry.recv() => {
                if value.is_none() { break; }
                continue;
            }
            result = connect => match result {
                Ok(stream) => stream,
                Err(error) => {
                    publish_unavailable(
                        &state,
                        &wake,
                        generation,
                        attempt,
                        format!("Host unavailable: {error}"),
                        reconnect_delay,
                    );
                    match wait_for_retry(reconnect_delay, &mut retry, &mut stop).await {
                        WorkerSignal::Stop => break,
                        WorkerSignal::Retry => continue,
                        WorkerSignal::Elapsed => {
                            reconnect_delay = (reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
                            continue;
                        }
                    }
                }
            }
        };
        let (mut reader, mut writer) = stream.into_split();
        if let Err(error) = write_desktop_frame(&mut writer, &{
            let mut registration = config.registration.clone();
            if let LocalClientFrame::Register { frontend_generation, .. } = &mut registration { *frontend_generation = generation; }
            registration
        }).await {
            publish_unavailable(
                &state,
                &wake,
                generation,
                attempt,
                format!("Host registration failed: {error}"),
                reconnect_delay,
            );
            match wait_for_retry(reconnect_delay, &mut retry, &mut stop).await {
                WorkerSignal::Stop => break,
                WorkerSignal::Retry => continue,
                WorkerSignal::Elapsed => {
                    reconnect_delay = (reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
                    continue;
                }
            }
        }

        // A length-prefixed read is not cancellation safe. Keep it in its own
        // bounded lane so an outbound command cannot discard a partial frame.
        let (incoming_tx, mut incoming) = mpsc::channel(32);
        let _reader = DesktopReader(tokio::spawn(async move {
            loop {
                let frame =
                    crate::local_ipc::read_json_frame::<_, polar_station_protocol::DesktopWireEvent>(&mut reader).await;
                let finished = !matches!(&frame, Ok(Some(_)));
                if incoming_tx.send(frame).await.is_err() || finished {
                    break;
                }
            }
        }));
        let registration_deadline = tokio::time::Instant::now() + IO_TIMEOUT;
        let mut registered = false;
        let (disconnect_reason, retry_immediately) = loop {
            let next_write = {
                let mut state = state.lock().unwrap_or_else(|v| v.into_inner());
                state.requests.next_write().map(|frame| (state.requests.ticket(&frame), frame))
            };
            if let Some((ticket, frame)) = next_write {
                if let Err(error) = write_attempt(&mut writer, &frame, ticket).await {
                    break (format!("Host write failed: {error}"), false);
                }
                continue;
            }
            let request_deadline = state.lock().unwrap_or_else(|v| v.into_inner()).requests.deadline();
            tokio::select! {
                _ = stop.changed() => return,
                _ = tokio::time::sleep_until(registration_deadline), if !registered => {
                    break ("Local Host registration timed out after 8 seconds".to_owned(), false);
                }
                _ = tokio::time::sleep_until(request_deadline.unwrap_or(registration_deadline)), if request_deadline.is_some() => {
                    let mut state = state.lock().unwrap_or_else(|v| v.into_inner());
                    for failure in state.requests.expire(tokio::time::Instant::now()) {
                        if !state.push(DesktopClientEvent::RequestFailed { generation, failure }) {
                            state.replace_with_unavailable(generation, 1, "Request completion lane overflow".into(), INITIAL_RECONNECT_DELAY);
                        }
                    }
                    drop(state); wake();
                }
                value = retry.recv() => {
                    if value.is_none() { return; }
                    break ("Reconnect requested".to_owned(), true);
                }
                maybe_frame = outbound.recv() => {
                    let Some((frame_generation, sequence, frame)) = maybe_frame else { return; };
                    if frame_generation != generation {
                        continue;
                    }
                    let ticket = {
                        let mut state = state.lock().unwrap_or_else(|v| v.into_inner());
                        let ticket = state.requests.ticket(&frame);
                        if ticket.map(|(seq,_)| seq) != sequence || !state.requests.writing(&frame) { continue; }
                        ticket
                    };
                    if let Err(error) = write_attempt(&mut writer, &frame, ticket).await {
                        break (format!("Host write failed: {error}"), false);
                    }
                    if let LocalClientFrame::ApplicationRequest {
                        request: polar_station_protocol::ClientApplicationMessage::ControlCenterV1(request),
                    } = &frame {
                        tracing::info!(target:"polar_station_operation", component="Desktop", event="request_sent",
                            request_id=request.request_id.as_str(), generation);
                    }
                }
                result = incoming.recv() => {
                    let (reply_attempt, result) = match result.unwrap_or(Ok(None)) {
                        Ok(Some(polar_station_protocol::DesktopWireEvent::Progress { request_progress, stage })) => {
                            state.lock().unwrap_or_else(|e|e.into_inner()).requests.progress(request_progress,stage);
                            continue;
                        }
                        Ok(Some(polar_station_protocol::DesktopWireEvent::Frame(wire))) => (wire.attempt, Ok(Some(wire.frame))),
                        Ok(None) => (None, Ok(None)),
                        Err(error) => (None, Err(error)),
                    };
                    match result {
                        Ok(Some(LocalHostFrame::RegistrationRejected { error })) => {
                            break (format!("{}: {}", error.code, error.message), false);
                        }
                        Ok(Some(LocalHostFrame::Ping { nonce })) => {
                            if let Err(error) = write_desktop_frame(
                                &mut writer,
                                &LocalClientFrame::Pong { nonce },
                            ).await {
                                break (format!("Host heartbeat reply failed: {error}"), false);
                            }
                        }
                        Ok(Some(mut frame)) => {
                            if let LocalHostFrame::Registered { host_control_versions, .. } = &frame {
                                if host_control_versions.and_then(|v| v.desktop) != Some(polar_station_protocol::DESKTOP_CONTROL_CONTRACT_VERSION) {
                                    break ("Desktop/Host IPC contract mismatch. Install the matching Polar Station desktop and managed Host artifacts together.".into(), false);
                                }
                            }
                            if frame.validate().is_err() {
                                break ("Host sent an invalid desktop frame".to_owned(), false);
                            }
                            if state.lock().unwrap_or_else(|value| value.into_inner())
                                .validate_inbound_extension(&frame).is_err() {
                                break ("Host sent an unnegotiated or oversized extension response".to_owned(), false);
                            }
                            let correlated = state.lock().unwrap_or_else(|v| v.into_inner()).requests.response_attempt(&frame, reply_attempt);
                            match correlated {
                                Ok(Some(false)) => continue,
                                Err(reason) => break (format!("Host response identity error: {reason}"), false),
                                _ => {},
                            }
                            if config.client_state_path.is_some() {
                                if let LocalHostFrame::ApplicationResponse {response:polar_station_protocol::HostApplicationMessage::SettingsV1(response)}=&mut frame {
                                    let appearance=backend.lock().unwrap_or_else(|v|v.into_inner()).preferences.appearance.clone();
                                    if let polar_station_protocol::SettingsResultV1::Projection {projection,theme_projection,tmux_status_bar,..}=&mut response.result {
                                        if let Some(value)=appearance {projection.appearance=value;}
                                        else {let _=content.try_send(DesktopWorkerRequest::Preferences(preferences::Change::Initialize(projection.appearance.clone())));}
                                        **theme_projection=projection.appearance.theme.projection();
                                        let mut state=state.lock().unwrap_or_else(|v|v.into_inner());
                                        if let Some(configured) = tmux_status_bar { projection.tmux_status_bar = configured.clone(); }
                                        state.backend_settings_revision=projection.revision;
                                        state.present_settings(projection);
                                        response.revision=projection.revision;
                                    } else if let polar_station_protocol::SettingsResultV1::Error {projection:Some(projection),tmux_status_bar,..}=&mut response.result {
                                        if let Some(value)=appearance {projection.appearance=value;}
                                        let mut state=state.lock().unwrap_or_else(|v|v.into_inner());
                                        if let Some(configured) = tmux_status_bar { projection.tmux_status_bar = configured.clone(); }
                                        state.backend_settings_revision=projection.revision;
                                        state.present_settings(projection);
                                        response.revision=projection.revision;
                                    } else {
                                        let mut state=state.lock().unwrap_or_else(|v|v.into_inner());
                                        state.backend_settings_revision=response.revision;
                                        response.revision=state.settings_revision;
                                    }
                                }
                            }
                            let accepted = state
                                .lock()
                                .unwrap_or_else(|value| value.into_inner())
                                .accept_host_frame(generation, frame);
                            if !accepted {
                                let ready = state
                                    .lock()
                                    .unwrap_or_else(|value| value.into_inner())
                                    .is_ready();
                                if !ready {
                                    break ("Host did not complete registration before sending data".to_owned(), false);
                                }
                                state
                                    .lock()
                                    .unwrap_or_else(|value| value.into_inner())
                                    .replace_with_unavailable(
                                        generation,
                                        attempt.saturating_add(1).max(1),
                                        "Desktop event queue reached its bound".to_owned(),
                                        reconnect_delay,
                                    );
                                wake();
                                break ("desktop event queue reached its bound".to_owned(), false);
                            }
                            if state
                                .lock()
                                .unwrap_or_else(|value| value.into_inner())
                                .is_ready()
                            {
                                if !registered {
                                    backend.lock().unwrap_or_else(|v|v.into_inner()).transitioning=false;
                                    tracing::info!(target: "polar_station_operation", component="Desktop", event="ipc_registered", generation);
                                    if config.client_state_path.is_some() && endpoint.host_id.is_some() {let _=content.try_send(DesktopWorkerRequest::Preferences(preferences::Change::Connected(endpoint.clone())));}

                                }
                                registered = true;
                                reconnect_delay = INITIAL_RECONNECT_DELAY;
                                attempt = 0;
                            }
                            wake();
                        }
                        Ok(None) => break ("Host disconnected".to_owned(), false),
                        Err(error) => break (format!("Host read failed: {error}"), false),
                    }
                }
            }
        };
        let next_attempt = attempt.saturating_add(1).max(1);
        let retry_after = if retry_immediately {
            Duration::ZERO
        } else {
            reconnect_delay
        };
        publish_unavailable(
            &state,
            &wake,
            generation,
            next_attempt,
            disconnect_reason,
            retry_after,
        );
        if !retry_immediately {
            match wait_for_retry(reconnect_delay, &mut retry, &mut stop).await {
                WorkerSignal::Stop => break,
                WorkerSignal::Retry => {}
                WorkerSignal::Elapsed => {
                    reconnect_delay = (reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
                }
            }
        }
    }
}

struct DesktopReader(tokio::task::JoinHandle<()>);

impl Drop for DesktopReader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn write_attempt<W: AsyncWrite + Unpin>(
    writer: &mut W, frame: &LocalClientFrame, ticket: Option<(u64, tokio::time::Instant)>,
) -> Result<()> {
    let deadline_unix_ms = ticket.map(|(_, deadline)| {
        let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        duration_millis(wall + deadline.saturating_duration_since(tokio::time::Instant::now()))
    });
    let wire = polar_station_protocol::DesktopWireFrame {
        attempt: ticket.map(|(seq, _)| seq), deadline_unix_ms, frame,
    };
    let write = write_desktop_frame(writer, &wire);
    match ticket {
        Some((_, deadline)) => tokio::time::timeout_at(deadline, write).await.context("request expired during desktop IPC write")?,
        None => write.await,
    }
}

async fn write_desktop_frame<W, T>(writer: &mut W, frame: &T) -> Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    tokio::time::timeout(
        IO_TIMEOUT,
        crate::local_ipc::write_json_frame(writer, frame),
    )
    .await
    .context("desktop IPC write timed out")??;
    Ok(())
}

fn publish_unavailable(
    state: &Arc<Mutex<DesktopClientStateMachine>>,
    wake: &Wake,
    generation: u64,
    attempt: u32,
    message: String,
    retry_after: Duration,
) {
    let mut state = state.lock().unwrap_or_else(|value| value.into_inner());
    state.replace_with_unavailable(generation, attempt, message, retry_after);
    drop(state);
    wake();
}

enum WorkerSignal {
    Elapsed,
    Retry,
    Stop,
}

async fn wait_for_retry(
    delay: Duration,
    retry: &mut mpsc::Receiver<()>,
    stop: &mut watch::Receiver<bool>,
) -> WorkerSignal {
    tokio::select! {
        _ = tokio::time::sleep(delay) => WorkerSignal::Elapsed,
        value = retry.recv() => if value.is_some() {
            WorkerSignal::Retry
        } else {
            WorkerSignal::Stop
        },
        _ = stop.changed() => WorkerSignal::Stop,
    }
}

fn validate_socket_endpoint(socket_path: &PathBuf) -> Result<()> {
    let parent = socket_path
        .parent()
        .context("Host socket has no parent directory")?;
    let parent_metadata = fs::symlink_metadata(parent)
        .with_context(|| format!("cannot inspect Host socket directory {}", parent.display()))?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        bail!("Host socket directory is not a real directory");
    }
    let effective_user = unsafe { libc::geteuid() };
    if parent_metadata.uid() != effective_user {
        bail!("Host socket directory belongs to another user");
    }
    if parent_metadata.permissions().mode() & 0o7777 != 0o700 {
        bail!("Host socket directory permissions are not 0700");
    }

    let socket_metadata = fs::symlink_metadata(socket_path)
        .with_context(|| format!("cannot inspect Host socket {}", socket_path.display()))?;
    if socket_metadata.file_type().is_symlink() || !socket_metadata.file_type().is_socket() {
        bail!("Host endpoint is not a real Unix socket");
    }
    if socket_metadata.uid() != effective_user {
        bail!("Host socket belongs to another user");
    }
    if socket_metadata.permissions().mode() & 0o7777 != 0o600 {
        bail!("Host socket permissions are not 0600");
    }
    Ok(())
}


