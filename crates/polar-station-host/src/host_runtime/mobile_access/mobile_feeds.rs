//! One authorized foreground projection per Browse socket. No idle list timer.
use super::*;
use polar_station_protocol::{ApplicationStateApiV1 as Api, LocalHostFrame, SessionFeedEventV1};
use polar_station_runtime::services::application_state::ProjectionReceiver;
use MobileFeedUpdateV1 as Update;
use MobileFeedV1 as Feed;

pub(super) struct Subscription {
    request: MobileFeedWatchV1,
    grant: ActiveMobileGrant,
    permission: MobileAuthorizationV1,
    application: ProjectionReceiver,
    sessions: broadcast::Receiver<SessionFeedEventV1>,
    published: watch::Receiver<u64>,
    layout: watch::Receiver<Option<(String, u64)>>,
    layout_changed: bool,
    deadline: Option<Instant>,
    expiry: Option<Instant>,
    seq: u64,
    since: Option<String>,
    previous: Option<String>,
    inbox: Vec<MobileInboxItemV1>,
}

impl MobileAccess {
    pub(super) async fn watch_feeds(
        &self,
        peer: &str,
        rpc: &MobileRpcRequestV1,
        slot: &mut Option<Subscription>,
    ) -> Result<MobileReply, ProtocolError> {
        let grant = self.mobile_grant(peer).await?;
        let permission: MobileAuthorizationV1 =
            serde_json::from_str(&grant.authorization).map_err(|_| revoked())?;
        if !permission.validate() {
            return Err(revoked());
        }
        let request: MobileFeedWatchV1 = params(rpc)?;
        let invalid = || ProtocolError::new("invalid_request", "Invalid mobile feed scope", false);
        if request.subscription_id == 0
            || request
                .inbox_since
                .as_ref()
                .is_some_and(|v| request.visible != Feed::Inbox || v.len() != 64)
            || request
                .since_cursor
                .as_ref()
                .is_some_and(|v| v.len() > 2048)
            || request.visible != Feed::Sessions
                && (request.since_cursor.is_some()
                    || request.view.is_some()
                    || request.status_filter.is_some())
        {
            return Err(invalid());
        }
        let state = self
            .state
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(unavailable)?;
        let scope = MobileSessionReadScope {
            host_node_id: &self.node_id,
            grant_id: &grant.grant_id,
            grant_revision: grant.revision,
            host_epoch: "",
            view: request.view.as_ref(),
            status_filter: request.status_filter.as_deref(),
        };
        MobileSessionCatalogReadV1 {
            view: request.view.clone(),
            status_filter: request.status_filter.clone(),
            ..Default::default()
        }
        .resume(&self.cursor_key, &scope, 1..=u64::MAX)
        .map_err(|_| invalid())?;
        let ack = MobileReply::Json(json!(MobileFeedWatchAckV1 {
            subscription_id: request.subscription_id,
            grant_id: grant.grant_id.clone(),
            grant_revision: grant.revision
        }));
        if let Some(old) = slot {
            if old.grant != grant {
                return Err(revoked());
            }
            if old.request.subscription_id >= request.subscription_id {
                let mut updated = old.request.clone();
                updated.constrained = request.constrained;
                if updated != request {
                    return Err(invalid());
                }
                old.request = updated;
                return Ok(ack);
            }
        }
        *slot = Some(Subscription {
            application: state.application_state.subscribe(),
            sessions: state.sessions.subscribe(),
            published: state.session_lifecycle.subscribe_catalog(),
            layout: state.frontends.tab_layout.subscribe(),
            layout_changed: false,
            deadline: (request.visible != Feed::None).then(Instant::now),
            expiry: None,
            seq: 0,
            since: request.since_cursor.clone(),
            previous: None,
            inbox: vec![],
            grant,
            permission,
            request,
        });
        Ok(ack)
    }
}

impl Subscription {
    // The deadline survives a competing RPC winning the outer select.
    pub(super) async fn ready(slot: &mut Option<Self>) -> Result<()> {
        let Some(sub) = slot.as_mut().filter(|s| s.request.visible != Feed::None) else {
            return std::future::pending().await;
        };
        loop {
            let sessions = sub.request.visible != Feed::Inbox;
            tokio::select! {
                biased;
                _=async { if let Some(t)=sub.deadline {tokio::time::sleep_until(t).await} else {std::future::pending().await} } => return Ok(()),
                _=async { if let Some(t)=sub.expiry {tokio::time::sleep_until(t).await} else {std::future::pending().await} } => return Ok(()),
                event=sub.application.recv() => {
                    let LocalHostFrame::ApplicationStateChanged{api,..}=event? else {continue};
                    if !matches!(api, Api::InboxV1 | Api::SettingsV1 | Api::ControlCenterV1)
                        && !(sessions && api == Api::CodexV1) { continue }
                },
                result=sub.layout.changed(), if sub.request.visible == Feed::DesktopTabs => {
                    result?;
                    sub.layout_changed = true;
                }
                result=sub.published.changed(), if sessions => result?,
                event=sub.sessions.recv(), if sessions => {
                    if matches!(event, Err(broadcast::error::RecvError::Closed)) {anyhow::bail!("Session registry closed")}
                }
            }
            sub.deadline.get_or_insert_with(|| {
                Instant::now()
                    + Duration::from_millis(if sub.request.constrained { 2000 } else { 500 })
            });
        }
    }

    pub(super) async fn frame(
        &mut self,
        host: &MobileAccess,
        peer: &str,
    ) -> Result<Option<String>> {
        self.deadline = None;
        let state = host
            .state
            .get()
            .and_then(Weak::upgrade)
            .context("Host stopped")?;
        let update = match self.request.visible {
            Feed::None => return Ok(None),
            Feed::Inbox => {
                let page = host
                    .inbox(&state, &self.grant, &self.permission, Default::default())
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e.code))?;
                self.expiry = page.items.last().map(|row| {
                    Instant::now()
                        + Duration::from_millis(
                            row.created_at_ms
                                .saturating_add(NOTICE_RETENTION_MS)
                                .saturating_sub(now_ms().max(0) as u64)
                                .max(1),
                        )
                });
                if self.seq > 0 && self.inbox == page.items {
                    return Ok(None);
                }
                self.notice_update(page)
            }
            Feed::DesktopTabs if std::mem::take(&mut self.layout_changed) => Update::Resync,
            Feed::Sessions | Feed::DesktopTabs => {
                let mut query = MobileSessionCatalogReadV1 {
                    view: self.request.view.clone(),
                    status_filter: self.request.status_filter.clone(),
                    since_cursor: self.since.clone(),
                    ..Default::default()
                };
                let mut result = host
                    .list(
                        &state,
                        &self.grant,
                        &self.permission.read,
                        query.clone(),
                        true,
                    )
                    .await;
                if result.as_ref().is_err_and(|e| e.code == "cursor_expired") {
                    query.since_cursor = None;
                    result = host
                        .list(
                            &state,
                            &self.grant,
                            &self.permission.read,
                            query.clone(),
                            true,
                        )
                        .await;
                }
                let MobileCatalogResultV1 {
                    page, host_label, ..
                } = result.map_err(|e| anyhow::anyhow!("{}", e.code))?;
                if self.seq > 0 && query.since_cursor.is_some() && page.changes.is_empty() {
                    return Ok(None);
                }
                let revision = page
                    .next_page_cursor
                    .clone()
                    .or_else(|| page.sync_cursor.clone());
                if self.seq > 0 && self.previous == revision {
                    return Ok(None);
                }
                self.previous = revision;
                self.since = page.sync_cursor.clone();
                if self.request.visible == Feed::DesktopTabs
                    || (page.next_page_cursor.is_some()
                        && (query.since_cursor.is_some() || self.request.extended || self.seq > 0))
                {
                    Update::Resync
                } else {
                    Update::Sessions {
                        base: query.since_cursor,
                        host_label,
                        page,
                    }
                }
            }
        };
        self.seq = self.seq.checked_add(1).context("feed sequence exhausted")?;
        let mut event = MobileFeedEventV1 {
            version: MOBILE_VERSION,
            kind: "feeds.changed".into(),
            subscription_id: self.request.subscription_id,
            seq: self.seq,
            feed: self.request.visible,
            update,
        };
        let mut wire = serde_json::to_string(&event)?;
        if wire.len() > MOBILE_MAX_MESSAGE_BYTES {
            event.update = Update::Resync;
            wire = serde_json::to_string(&event)?;
        }
        ensure!(
            host.mobile_grant(peer).await.ok().as_ref() == Some(&self.grant),
            "grant revoked"
        );
        Ok(Some(wire))
    }

    fn notice_update(&mut self, mut page: MobileInboxPageV1) -> Update {
        let previous = std::mem::replace(&mut self.inbox, page.items.clone());
        let base = std::mem::replace(&mut self.previous, page.cursor.clone());
        if self.seq == 0 && page.cursor.is_some() && page.cursor == self.request.inbox_since {
            page.items.clear();
            page.replace = false;
            return Update::Inbox {
                base: page.cursor.clone(),
                page,
            };
        }
        // Preserve the Host ordering when timestamps tie.
        if base.is_some()
            && !page
                .items
                .windows(2)
                .any(|p| p[0].created_at_ms == p[1].created_at_ms)
        {
            page.removed = previous
                .iter()
                .filter(|old| !page.items.iter().any(|row| row.id == old.id))
                .map(|row| row.id.clone())
                .collect();
            page.items.retain(|row| !previous.contains(row));
            page.replace = false;
            if serde_json::to_vec(&page).is_ok_and(|bytes| bytes.len() <= 32 * 1024) {
                return Update::Inbox { base, page };
            }
            page.items = self.inbox.clone();
            page.removed.clear();
            page.replace = true;
        }
        Update::Inbox { base: None, page }
    }
}
