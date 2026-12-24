use super::*;
use polar_station_runtime::services::inbox_service::{NoticeSnapshotOrigin, NoticeSnapshotSink};

impl MobileAccess {
    pub(in crate::host_runtime) fn snapshot_sink(self: &Arc<Self>) -> NoticeSnapshotSink {
        let access = Arc::downgrade(self);
        let (sender, mut pending) = tokio::sync::mpsc::channel::<NoticeSnapshotOrigin>(8);
        tokio::spawn(async move {
            while let Some(origin) = pending.recv().await {
                let Some(access) = access.upgrade() else { break; };
                // A stale screenshot can show an unrelated later turn.
                if now_ms().saturating_sub(origin.created_at_ms as i64) > 1000 { continue; }
                match tokio::time::timeout(Duration::from_secs(1), access.capture_notice(origin)).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => tracing::warn!(code = %error.code, "Station notice snapshot unavailable"),
                    Err(_) => tracing::warn!(code = "capture_timeout", "Station notice snapshot timed out"),
                }
            }
        });
        sender
    }

    pub(super) async fn capture_notice(&self, origin: NoticeSnapshotOrigin) -> Result<(), ProtocolError> {
        let state = self.state.get().and_then(Weak::upgrade).ok_or_else(unavailable)?;
        if self.saved_notice(&origin.id).await?.is_none() {
            self.capture_notice_screen(&state, origin, true).await?;
        }
        Ok(())
    }

    async fn saved_notice(&self, id: &str) -> Result<Option<Vec<u8>>, ProtocolError> {
        let store = self.stores.snapshots.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || store.notice(id)).await.map_err(|_| unavailable())?
            .map_err(|_| unavailable())
    }

    async fn capture_notice_screen(&self, state: &AppState, origin: NoticeSnapshotOrigin, historical: bool)
        -> Result<Value, ProtocolError>
    {
        let closed = || ProtocolError::new("terminal_closed", "The original terminal is no longer available.", false);
        let target = state.targets.get(&origin.target).ok_or_else(changed_session)?;
        let execution_target = ExecutionTarget::new(origin.target.clone()).map_err(|_| changed_session())?;
        let revision = target.configuration_revision();
        let mut candidate = if let Some(codex) = &origin.codex {
            #[cfg(feature = "codex-control")]
            {
                let service = state.codex.as_ref().ok_or_else(unavailable)?;
                service.current_notice_terminal(codex, !historical).await
                    .map_err(|error| ProtocolError::new(error.code, error.message, true))?
                    .ok_or_else(closed)?
            }
            #[cfg(not(feature = "codex-control"))]
            {
                let _ = codex;
                return Err(closed());
            }
        } else {
            let session = origin.session.as_deref().ok_or_else(closed)?;
            state.session_lifecycle.published_session(&origin.target, revision, session).await.ok_or_else(closed)?
        };
        state.session_lifecycle.confirm_publication(
            &origin.target, revision, &state.ssh_connections, std::slice::from_mut(&mut candidate),
        ).await;
        let binding = candidate.binding.as_ref().filter(|_| candidate.available).ok_or_else(closed)?;
        let key = candidate.fact.identity.tmux_session_id.as_str();
        if origin.codex.is_none() {
            let instance = terminal_notice_instance(&origin.target, key,
                &fingerprint(binding.server_generation.as_bytes()), binding.created_unix_seconds);
            if origin.instance.as_deref() != Some(&instance) {
                return Err(changed_session());
            }
        }
        if historical && (binding.created_unix_seconds.max(0) as u64 > origin.created_at_ms / 1000
            || origin.session.as_deref().is_some_and(|session| session != key && session != binding.session_id))
        {
            return Err(changed_session());
        }
        let epoch = state.sessions.epoch();
        let (locator, _) = published_locator(&self.node_id, epoch, &execution_target, revision, &candidate);
        let (pane, _) = self.observe_input_pane(state, &origin.target, binding, revision, epoch).await?;
        self.save_terminal_screen(state, locator, &pane, historical.then_some(origin.id)).await
    }

    async fn current_notice_snapshot(&self, state: &AppState, allowed: &BTreeSet<ExecutionTarget>, id: &str, record: &str)
        -> Result<Value, ProtocolError>
    {
        #[cfg(feature = "codex-control")]
        let origin = if record.starts_with("codex:") {
            let completion = state.inbox.mobile_codex_completion(&self.node_id, id).await?;
            NoticeSnapshotOrigin {
                id: record.into(), target: completion.origin.execution_target_id.clone(),
                session: completion.origin.tmux_session_id.clone(), instance: None,
                codex: Some(completion.origin), created_at_ms: completion.created_at_ms,
            }
        } else {
            state.inbox.terminal_snapshot_origin(record).await?
        };
        #[cfg(not(feature = "codex-control"))]
        let origin = {
            let _ = id;
            state.inbox.terminal_snapshot_origin(record).await?
        };
        let target = ExecutionTarget::new(&origin.target).map_err(|_| changed_session())?;
        if !allowed.contains(&target) { return Err(denied()); }
        let mut value = self.capture_notice_screen(state, origin, false).await?;
        value["notice_fallback"] = json!(true);
        Ok(value)
    }

    pub(super) async fn read_saved_snapshot(&self, state: &AppState, allowed: &BTreeSet<ExecutionTarget>,
        input: MobileSavedSnapshotRead) -> Result<Value, ProtocolError> {
        let scope = |locator: &MobileSessionLocatorV1| {
            locator.validate().map_err(|_| changed_session())?;
            if locator.host_node_id != self.node_id || !allowed.contains(&locator.session_key.execution_target) {
                return Err(denied());
            }
            saved_snapshot_scope(locator).map_err(|_| unavailable())
        };
        let store = self.stores.snapshots.clone();
        let mut capture_if_empty = None;
        let data = match input {
            MobileSavedSnapshotRead::Capture { locator } => {
                scope(&locator)?;
                return self.capture_saved_screen(state, locator).await;
            }
            MobileSavedSnapshotRead::Notice { id } => {
                let record = id.strip_prefix(&format!("{}/", self.node_id))
                    .filter(|record| !record.is_empty() && record.len() <= 512).ok_or_else(denied)?;
                match self.saved_notice(record).await? {
                    Some(data) => Some(data),
                    None => return self.current_notice_snapshot(state, allowed, &id, record).await,
                }
            }
            MobileSavedSnapshotRead::Latest { locator } => {
                let scope = scope(&locator)?;
                tokio::task::spawn_blocking(move || store.adjacent(scope, None)).await.map_err(|_| unavailable())?.map_err(|_| unavailable())?
            }
            MobileSavedSnapshotRead::Open { locator } => {
                let scope = scope(&locator)?;
                capture_if_empty = Some(locator);
                tokio::task::spawn_blocking(move || store.adjacent(scope, None)).await.map_err(|_| unavailable())?.map_err(|_| unavailable())?
            }
            MobileSavedSnapshotRead::Adjacent { locator, cursor, older } => {
                let scope = scope(&locator)?;
                let before = Some((cursor.captured_at_ms, cursor.capture_id.to_string(), older));
                tokio::task::spawn_blocking(move || store.adjacent(scope, before)).await.map_err(|_| unavailable())?.map_err(|_| unavailable())?
            }
        };
        let Some(data) = data else {
            return match capture_if_empty {
                Some(locator) => self.capture_saved_screen(state, locator).await,
                None => Ok(Value::Null),
            };
        };
        let value: Value = serde_json::from_slice(&polar_station_protocol::mobile_terminal_wire::unpack_terminal_cache(&data)
            .map_err(|_| unavailable())?).map_err(|_| unavailable())?;
        let locator = serde_json::from_value(value["locator"].clone()).map_err(|_| unavailable())?;
        scope(&locator)?;
        Ok(value)
    }

    async fn capture_saved_screen(&self, state: &AppState, locator: MobileSessionLocatorV1) -> Result<Value, ProtocolError> {
        let (published, revision, epoch) = self.selected_terminal(state, &locator).await?;
        let binding = published.binding.as_ref().ok_or_else(changed_session)?;
        let (pane, _) = self.observe_input_pane(state, locator.session_key.execution_target.as_str(), binding, revision, &epoch).await?;
        self.save_terminal_screen(state, locator, &pane, None).await
    }

    async fn save_terminal_screen(&self, state: &AppState, locator: MobileSessionLocatorV1,
        pane: &SessionReference, notice: Option<String>) -> Result<Value, ProtocolError> {
        let backend = Backend { state: state.clone() };
        let (columns, rows, styled) = backend.panes().capture_mobile_snapshot(pane).await?;
        let captured_at = now_ms();
        let id = polar_identity::generation::new_uuid_v7();
        let scope = saved_snapshot_scope(&locator).map_err(|_| unavailable())?;
        let value = json!({"locator": locator, "capture_id": id, "captured_at_ms": captured_at,
            "columns": columns, "rows": rows, "styled": styled, "text": "",
            "notice_id": notice.as_ref().map(|id| format!("{}/{id}", self.node_id))});
        let data = serde_json::to_vec(&value).map_err(|_| unavailable())?;
        if data.len() > MOBILE_MAX_MESSAGE_BYTES.saturating_sub(1024) {
            return Err(ProtocolError::new("snapshot_too_large", "The current screen exceeds the snapshot size limit", false));
        }
        let packed = polar_station_protocol::mobile_terminal_wire::pack_terminal_cache(&data).map_err(|_| unavailable())?;
        let store = self.stores.snapshots.clone();
        tokio::task::spawn_blocking(move || store.save(id.to_string(), scope, captured_at, notice, packed))
            .await.map_err(|_| unavailable())?.map_err(|_| unavailable())?;
        Ok(value)
    }
}
