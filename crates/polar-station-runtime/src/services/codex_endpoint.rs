//! Station's adapter to the existing upstream remote client; no embedded startup.
use codex_app_server_protocol::{ServerNotification, ServerRequest, ThreadItemPayload};
use polar_inhouse_backend_codex::client::{
    connect_unix, next_event, AppServerEvent, SessionRequests,
};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};

pub(super) struct EndpointEvent {
    pub endpoint_id: String,
    pub generation: u64,
    pub event: AppServerEvent,
    pub callback: Option<polar_inhouse_backend_codex::client::Callback>,
}

pub(super) struct CodexEndpoint {
    pub(super) codex_home: Option<String>,
    pub(super) input_filter: tokio::sync::OnceCell<Result<String, String>>,
    pub(super) reading_page: std::sync::Mutex<Option<super::codex_conversation::ReadingPage>>,
    handle: SessionRequests,
    local_socket_path: String,
    connected: Arc<AtomicBool>,
    stop: Option<oneshot::Sender<()>>,
    forward: Option<Arc<super::ssh_socket_forward::SshSocketForward>>,
}

pub(super) use polar_inhouse_backend_codex::client::RequestFailure as RpcFailure;

impl CodexEndpoint {
    pub async fn connect(
        endpoint_id: String,
        generation: u64,
        socket_path: &str,
        events: mpsc::Sender<EndpointEvent>,
        forward: Option<Arc<super::ssh_socket_forward::SshSocketForward>>,
    ) -> Result<Self, RpcFailure> {
        let mut client = connect_unix(
            std::path::Path::new(socket_path),
            "polar_station",
            vec![
                "item/agentMessage/delta".into(),
                "item/commandExecution/outputDelta".into(),
                "item/reasoning/textDelta".into(),
                "item/reasoning/summaryTextDelta".into(),
            ],
        )
        .await
        .map_err(|_| RpcFailure::Unavailable)?;
        let codex_home = match &client {
            polar_inhouse_backend_codex::client::AppServerClient::Remote(remote) => remote.codex_home().map(str::to_owned),
            _ => None,
        };
        let handle = SessionRequests::new(&client);
        let connected = Arc::new(AtomicBool::new(true));
        let live = connected.clone();
        let (stop, mut cancelled) = oneshot::channel();
        let transport = forward.clone();
        tokio::spawn(async move {
            loop {
                let event = tokio::select! {
                    _ = &mut cancelled => break,
                    event = next_event(&mut client) => event,
                };
                let event = if transport.as_ref().is_some_and(|f| !f.current()) {
                    None
                } else {
                    event
                };
                let (event, callback) = match event {
                    Some(received) => (Some(received.event), received.callback),
                    None => (None, None),
                };
                let disconnected = event
                    .as_ref()
                    .is_none_or(|e| matches!(e, AppServerEvent::Disconnected { .. }));
                if disconnected {
                    live.store(false, Ordering::Release);
                }
                let event = event.unwrap_or_else(|| AppServerEvent::Disconnected {
                    message: String::new(),
                });
                if !relevant_event(&event) {
                    continue;
                }
                // The upstream Remote client has an independent RPC worker and
                // event receiver. Backpressure here preserves ordered domain
                // facts without interrupting in-flight requests. Cancellation
                // must remain available while the domain consumer is busy.
                let send = tokio::select! {
                    _ = &mut cancelled => break,
                    send = events.send(EndpointEvent {
                        endpoint_id: endpoint_id.clone(),
                        generation,
                        callback,
                        event,
                    }) => send,
                };
                if send.is_err() || disconnected {
                    break;
                }
            }
            live.store(false, Ordering::Release);
            let _ = client.shutdown().await;
        });
        Ok(Self {
            codex_home,
            reading_page: Default::default(),
            input_filter: Default::default(),
            handle,
            local_socket_path: socket_path.to_owned(),
            connected,
            stop: Some(stop),
            forward,
        })
    }

    pub(super) fn ssh_forward(&self) -> Option<&super::ssh_socket_forward::SshSocketForward> {
        self.forward.as_deref()
    }

    pub fn connected(&self) -> bool {
        self.connected.load(Ordering::Acquire) && self.forward.as_ref().is_none_or(|f| f.current())
    }

    /// This is the local Host's private Unix-socket path. For SSH Direct
    /// endpoints the owned forwarding lease remains in `forward`.
    pub fn local_socket_path(&self) -> &str {
        &self.local_socket_path
    }

    pub async fn thread_metadata(&self, thread: &str) -> Result<Value, RpcFailure> {
        if !self.connected() { return Err(RpcFailure::Unavailable); }
        self.handle.thread_metadata(thread).await
    }

    pub async fn observe_thread(&self, thread: &str) -> Result<Value, RpcFailure> {
        if !self.connected() { return Err(RpcFailure::Unavailable); }
        self.handle.observe_thread(thread).await
    }

    pub async fn request(&self, method: &'static str, params: Value) -> Result<Value, RpcFailure> {
        self.request_with_timeout(method, params, Duration::from_secs(10)).await
    }

    pub async fn request_session_open(&self, method: &'static str, params: Value) -> Result<Value, RpcFailure> {
        self.request_with_timeout(method, params, Duration::from_secs(15)).await
    }

    #[tracing::instrument(
        target = "polar_station_operation",
        name = "codex_upstream_request",
        skip_all,
        fields(component = "Codex", method)
    )]
    async fn request_with_timeout(&self, method: &'static str, params: Value, timeout: Duration) -> Result<Value, RpcFailure> {
        if !self.connected() {
            return Err(RpcFailure::Unavailable);
        }
        self.handle
            .request(method, params, timeout)
            .await
    }
}

impl Drop for CodexEndpoint {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

pub(super) fn relevant_event(event: &AppServerEvent) -> bool {
    match event {
        AppServerEvent::ServerNotification(n) => match n.as_ref() {
            ServerNotification::ServerRequestResolved(_)
            | ServerNotification::ThreadStarted(_)
            | ServerNotification::ThreadStatusChanged(_)
            | ServerNotification::ThreadNameUpdated(_)
            | ServerNotification::ThreadClosed(_)
            | ServerNotification::TurnStarted(_)
            | ServerNotification::TurnCompleted(_) => true,
            ServerNotification::ItemCompleted(n) => {
                matches!(n.item.payload, ThreadItemPayload::AgentMessage { .. } | ThreadItemPayload::UserMessage { .. })
            }
            _ => false,
        },
        AppServerEvent::ServerRequest(r) => matches!(
            r.as_ref(),
            ServerRequest::CommandExecutionRequestApproval { .. }
                | ServerRequest::FileChangeRequestApproval { .. }
                | ServerRequest::ToolRequestUserInput { .. }
        ),
        AppServerEvent::Disconnected { .. } | AppServerEvent::Lagged { .. } => true,
        // These events belong to the native Codex Cloud backend.
        AppServerEvent::CloudInventoryChanged(_)
        | AppServerEvent::ThreadStreamDisconnected(_)
        | AppServerEvent::ThreadStreamReconnected(_) => false,
    }
}
