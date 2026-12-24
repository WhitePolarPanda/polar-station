//! Keep the subscription on the authenticated socket. The caller supplies the
//! latest reader intent, including after another RPC replaced that socket.
use super::super::{
    reader::{Reader, ReaderIntent},
    CONNECT_TIMEOUT,
};
use super::*;
use futures_util::SinkExt;
use polar_station_protocol::mobile_wire::*;
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
pub(in crate::mobile) struct Attached {
    request: Option<MobileFeedWatchV1>,
    seq: u64,
    grant_revision: u64,
    pending: Option<MobileFeedUpdateV1>,
    unsupported: bool,
    first_deadline: Option<tokio::time::Instant>,
    reader: Weak<Reader>,
    epoch: Arc<()>,
}

impl Attached {
    pub(in crate::mobile) fn receive(&mut self, text: &str) -> Result<bool> {
        if !text.contains("feeds.changed") {
            return Ok(false);
        }
        let Ok(event) = serde_json::from_str::<MobileFeedEventV1>(text) else {
            return Ok(false);
        };
        ensure!(
            event.version == MOBILE_VERSION && event.kind == "feeds.changed",
            "Invalid feed event"
        );
        let Some(req) = &self.request else {
            return Ok(true);
        };
        if event.subscription_id != req.subscription_id || event.seq <= self.seq {
            return Ok(true);
        }
        ensure!(event.feed == req.visible, "Unexpected feed scope");
        self.pending = Some(
            if self.pending.is_some() || self.seq.checked_add(1) != Some(event.seq) {
                MobileFeedUpdateV1::Resync
            } else {
                event.update
            },
        );
        self.seq = event.seq;
        self.first_deadline = None;
        Ok(true)
    }
}

impl Client {
    pub fn cancel_feed(&self, token: usize) {
        self.feed_waiter.send_if_modified(|owner| {
            if *owner != Some(token) {
                return false;
            }
            *owner = None;
            true
        });
    }

    /// Registration happens before the FFI call returns. A late cancellation
    /// can never disarm the replacement wait.
    pub fn feed_next(
        self: &Arc<Self>,
        reader: Option<Arc<Reader>>,
        restart: bool,
        constrained: bool,
        token: usize,
    ) -> impl std::future::Future<Output = Result<Value>> + Send + 'static {
        let client = self.clone();
        let mut owner = self.feed_waiter.subscribe();
        self.feed_waiter.send_replace(Some(token));
        let registered = *owner.borrow_and_update() == Some(token)
            && reader.as_ref().is_none_or(|r| r.register_feed(self, token));
        let mut cancel = self.cancel.subscribe();
        Box::pin(async move {
            let result = if registered && client.role == Some(Role::Browse) {
                client
                    .drive_feed(reader, restart, constrained, token, &mut owner, &mut cancel)
                    .await
            } else if client.role.is_none() {
                // Temporary address-test clients do not own a Browse lease.
                Ok(json!({"unsupported":true}))
            } else {
                Err(anyhow::anyhow!("Station request canceled"))
            };
            client.cancel_feed(token);
            result
        })
    }

    async fn drive_feed(
        self: &Arc<Self>,
        reader: Option<Arc<Reader>>,
        restart: bool,
        constrained: bool,
        token: usize,
        owner: &mut watch::Receiver<Option<usize>>,
        cancel: &mut watch::Receiver<u64>,
    ) -> Result<Value> {
        loop {
            let result = self
                .receive_feed(reader.clone(), restart, constrained, owner, cancel)
                .await;
            if result
                .as_ref()
                .is_err_and(|err| err.to_string().starts_with("grant_revoked"))
            {
                self.revoke_pairing()?;
                self.state.lock().await.disconnect();
            }
            if result.is_ok() && reader.is_some() && !owner.has_changed()? {
                self.recovered();
            }
            // Initial foreground reads return connection errors to the existing
            // native status banner. Only an established idle feed waits here.
            if restart || reader.is_none() || !result.as_ref().is_err_and(reconnectable) {
                return result;
            }
            ensure!(
                !owner.has_changed()? && !cancel.has_changed()?,
                "Station request canceled"
            );
            let waiting = self.wait_recovery(token);
            let ready = tokio::select! {
                biased;
                _=owner.changed()=>false,
                _=cancel.changed()=>false,
                ready=waiting=>ready
            };
            self.cancel_recovery(token);
            ensure!(
                ready && !owner.has_changed()? && !cancel.has_changed()?,
                "Station request canceled"
            );
            let mut state = self.state.lock().await;
            ensure!(
                !owner.has_changed()? && !cancel.has_changed()?,
                "Station request canceled"
            );
            if state.connection.as_ref().is_none_or(|c| c.unusable) {
                let Some(route) = state.reopen.clone().or_else(|| state.configured.clone()) else {
                    return result;
                };
                // Do not reserve a complete dial and route race in every idle
                // wait. Only allocate it while a reconnect is actually due.
                let opening = Box::pin(state.execute(
                    Call::Open(route),
                    self.discovered.subscribe(),
                    self.environment(),
                ));
                let opened = tokio::select! {
                    biased;
                    _=owner.changed()=>anyhow::bail!("Station request canceled"),
                    _=cancel.changed()=>anyhow::bail!("Station request canceled"),
                    opened=opening=>opened,
                };
                if let Err(error) = opened {
                    if error.to_string().starts_with("grant_revoked") {
                        self.revoke_pairing()?;
                    }
                    if !reconnectable(&error) && !lost_transport(&error) {
                        return Err(error);
                    }
                }
            }
        }
    }

    async fn receive_feed(
        self: &Arc<Self>,
        reader: Option<Arc<Reader>>,
        mut restart: bool,
        constrained: bool,
        owner: &mut watch::Receiver<Option<usize>>,
        cancel: &mut watch::Receiver<u64>,
    ) -> Result<Value> {
        let mut environment = self.environment().subscribe();
        loop {
            let mut interactive = self.interactive.subscribe();
            let mut state = self.state.lock().await;
            ensure!(
                !self.is_closed() && !owner.has_changed()? && !cancel.has_changed()?,
                "Station request canceled"
            );
            let path = environment.borrow_and_update().clone();
            ensure!(!path.suspended, "Station request canceled");
            let check = state.connected_path != path.path_revision && !path.offline;
            let connection = state
                .connection
                .as_mut()
                .filter(|c| !c.unusable)
                .context("transport_lost: Browse disconnected")?;
            if connection.feed.unsupported {
                return Ok(json!({"unsupported":true}));
            }
            if check {
                if let Err(e) = connection.probe_path().await {
                    state.connection = None;
                    anyhow::bail!("transport_lost: {e}")
                }
                state.connected_path = path.path_revision;
            }
            let connection = state.connection.as_mut().expect("checked connection");
            let same = reader
                .as_ref()
                .is_some_and(|r| Weak::ptr_eq(&Arc::downgrade(r), &connection.feed.reader));
            let old = connection.feed.request.as_ref();
            if restart || !same || old.is_none_or(|req| req.constrained != constrained) {
                ensure!(!path.offline, "transport_lost: waiting for network");
                let id = old.map_or(1, |req| req.subscription_id + 1);
                let mut request = if same && !restart && old.is_some() {
                    old.cloned().context("Missing subscription")?
                } else if let Some(r) = &reader {
                    r.watch_request(self, id)?
                } else {
                    MobileFeedWatchV1 {
                        subscription_id: id,
                        visible: MobileFeedV1::None,
                        constrained,
                        extended: false,
                        inbox_since: None,
                        since_cursor: None,
                        status_filter: None,
                        view: None,
                    }
                };
                request.constrained = constrained;
                let new = request.subscription_id == id;
                // Finish a sent RPC even if a view switch is already queued.
                let reply = connection.call(MOBILE_FEEDS_METHOD, json!(request)).await;
                let ack: MobileFeedWatchAckV1 = match reply {
                    Ok(value) => serde_json::from_value(value)?,
                    Err(e) if e.to_string().starts_with("method_not_allowed:") => {
                        connection.feed.unsupported = true;
                        return Ok(json!({"unsupported":true}));
                    }
                    Err(e) if lost_transport(&e) => {
                        state.connection = None;
                        anyhow::bail!("transport_lost: {e}")
                    }
                    Err(e) => return Err(e),
                };
                ensure!(
                    ack.subscription_id == request.subscription_id,
                    "Invalid subscription acknowledgment"
                );
                if new {
                    connection.feed = Attached {
                        reader: reader.as_ref().map(Arc::downgrade).unwrap_or_default(),
                        first_deadline: Some(tokio::time::Instant::now() + CONNECT_TIMEOUT),
                        ..Default::default()
                    };
                }
                connection.feed.request = Some(request);
                restart = false;
                if reader.is_none() {
                    return Ok(Value::Null);
                }
                if let Some(r) = &reader {
                    r.check_grant(&ack)?;
                    connection.feed.grant_revision = ack.grant_revision;
                }
            }
            let r = reader.as_ref().context("Missing reader")?;
            if let Some(update) = connection.feed.pending.take() {
                let desktop = connection
                    .feed
                    .request
                    .as_ref()
                    .is_some_and(|request| request.visible == MobileFeedV1::DesktopTabs);
                let revision = connection.feed.grant_revision;
                let epoch = Arc::downgrade(&connection.feed.epoch);
                let route = state.activated.as_ref().map(|(_, active)| {
                    json!({"route": active["route"], "address": active["address"]})
                });
                drop(state);
                ensure!(
                    !owner.has_changed()? && !cancel.has_changed()?,
                    "Station request canceled"
                );
                let result = match update {
                    MobileFeedUpdateV1::Resync => Box::pin(r.call(ReaderIntent::Refresh)).await,
                    other => r.commit_feed(other, owner, cancel, revision, epoch).await,
                };
                // Desktop availability belongs to the view. Keep the Browse
                // subscription alive so registration can wake the same reader.
                if desktop
                    && result
                        .as_ref()
                        .is_err_and(|e| e.to_string().starts_with("desktop_workspace_unavailable:"))
                {
                    return Ok(json!({"page":null,"has_more":false}));
                }
                if result
                    .as_ref()
                    .is_err_and(|e| e.to_string().starts_with("cursor_expired:"))
                {
                    restart = true;
                    continue;
                }
                return result.map(|mut value| {
                    if let (Some(object), Some(route)) = (value.as_object_mut(), route) {
                        object.insert("connection".to_owned(), route);
                    }
                    value
                });
            }
            let deadline = connection.feed.first_deadline;
            let received = tokio::select! {
                biased;
                _=owner.changed()=>anyhow::bail!("Station request canceled"),
                _=cancel.changed()=>anyhow::bail!("Station request canceled"),
                _=interactive.changed()=>continue,
                _=environment.changed()=>continue,
                frame=async {
                    match deadline {
                        Some(t)=>tokio::time::timeout_at(t,connection.next_frame()).await?,
                        None=>connection.next_frame().await,
                    }
                }=>frame
            };
            match received {
                Ok(Message::Text(text))
                    if connection.feed.receive(&text)? || connection.receive_keyboard(&text) => {}
                Ok(Message::Pong(_)) => {}
                Ok(Message::Ping(bytes)) => {
                    if connection.wire.send(Message::Pong(bytes)).await.is_err() {
                        state.connection = None;
                        anyhow::bail!("transport_lost: Browse keepalive failed")
                    }
                }
                _ => {
                    state.connection = None;
                    anyhow::bail!("transport_lost: Browse disconnected")
                }
            }
        }
    }
}


