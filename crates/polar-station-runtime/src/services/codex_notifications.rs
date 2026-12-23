//! Completion facts and immutable channel destinations; no provider I/O in the event reader.
use super::codex_control::{apply_turn, permissions, CodexControlService, ControlResult};
use super::codex_endpoint::{CodexEndpoint, RpcFailure};
use super::columbus::is_assistant_workdir;
use super::imessage_sender::now_ms;
use polar_station_inbox::{CodexCompletionOrigin, CodexCompletionStatus, InboxMessageId};
use polar_station_store_sqlite::{CodexBindingRow, CodexCheckpointRow, CodexNotificationRow};
use polar_station_protocol::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

const REPLY_PAGE_BYTES: usize = 4096;

impl CodexControlService {
    pub(super) async fn is_columbus_assistant(&self, endpoint: &str, thread: &str) -> bool {
        if let Some(cwd) = self.states.read().await.values().find(|state| {
            state.binding.endpoint_id == endpoint && state.binding.thread_id == thread
        }).and_then(|state| state.metadata.cwd.as_deref()) {
            return is_assistant_workdir(cwd);
        }
        if let Some(store) = self.columbus.get() {
            if store.matches_assistant_binding(endpoint, thread).await {
                return true;
            }
        }
        // Older completions do not persist their cwd. Read original thread metadata
        // through the app-server, with a short budget for the Inbox read.
        tokio::time::timeout(Duration::from_millis(850), async {
            let client = self.endpoint(endpoint).await.ok()?;
            let metadata = client.request("thread/read", json!({"threadId":thread,"includeTurns":false})).await.ok()?;
            let original = &metadata["thread"];
            (original["id"].as_str() == Some(thread))
                .then(|| original["cwd"].as_str().is_some_and(is_assistant_workdir))
        }).await.ok().flatten().unwrap_or(false)
    }

    pub(super) async fn get_completion(&self, id: &str) -> ControlResult<Option<CodexCompletion>> {
        let ledger = self.ledger.clone();
        let owner = self.owner.clone();
        let id = id.to_owned();
        let completion = tokio::task::spawn_blocking(move || ledger.completion(&owner, &id))
            .await
            .map_err(|_| "ledger_unavailable")?
            .map_err(|_| "ledger_unavailable")?;
        if let Some(record) = &completion {
            let origin = &record.origin;
            if self.is_columbus_assistant(&origin.endpoint_id, &origin.thread_id).await {
                return Ok(None);
            }
        }
        Ok(completion)
    }

    pub(super) async fn read_completion_reply(
        &self,
        id: &str,
        endpoint_id: &str,
        target: &str,
        cursor: Option<CodexCompletionReplyCursorV1>,
    ) -> ControlResult<CodexCompletionReplyPageV1> {
        let completion = self
            .get_completion(id)
            .await?
            .ok_or("completion_not_found")?;
        let origin = completion.origin;
        if origin.endpoint_id != endpoint_id || origin.execution_target_id != target {
            return Err("target_mapping_mismatch");
        }
        let client = self.endpoint(&origin.endpoint_id).await?;
        let config = self.config.read().await;
        if !config.enabled
            || !config.endpoints.iter().any(|endpoint| {
                endpoint.id == origin.endpoint_id
                    && endpoint.owner_host_id == origin.owner_host_id
                    && endpoint.execution_target_id == origin.execution_target_id
            })
        {
            return Err("endpoint_not_found");
        }
        drop(config);

        let mut cursor = cursor.unwrap_or_default();
        for _ in 0..3 {
            let response = client
                .request(
                    "thread/items/list",
                    json!({
                        "threadId": origin.thread_id,
                        "turnId": origin.turn_id,
                        "limit": CODEX_COMPLETION_REPLY_ITEM_LIMIT,
                        "sortDirection": "asc",
                        "cursor": cursor.provider_cursor,
                    }),
                )
                .await
                .map_err(RpcFailure::code)?;
            let page = completion_reply_page(&origin.turn_id, cursor, &response)?;
            cursor = match &page.next {
                Some(next) if page.parts.is_empty() => next.clone(),
                _ => return Ok(page),
            };
        }
        Ok(CodexCompletionReplyPageV1 {
            parts: Vec::new(),
            next: Some(cursor),
        })
    }

    pub(super) fn anchor_empty_history(&self, binding: &CodexBindingRow) -> ControlResult<()> {
        if self.ledger.checkpoint(&binding.id).map_err(|_| "ledger_unavailable")?.is_none() {
            self.ledger.record_completion(CodexCheckpointRow {
                binding_id: binding.id.clone(), binding_revision: binding.revision,
                last_reconciled_turn: None, bound_at_ms: binding.bound_at_ms,
                reconcile_status: "current".into(),
            }, vec![]).map_err(|_| "ledger_unavailable")?;
        }
        Ok(())
    }

    // Bind holds the mutation guard. Only the first explicit view needs a precise
    // turn anchor. Never replace a completion that arrived during observation.
    pub(super) async fn anchor_first_view(&self, binding: &CodexBindingRow, client: &CodexEndpoint) -> ControlResult<()> {
        let Some(mut checkpoint) = self.ledger.checkpoint(&binding.id).map_err(|_| "ledger_unavailable")? else { return Ok(()); };
        if checkpoint.last_reconciled_turn.is_some() || checkpoint.reconcile_status != "current" { return Ok(()); }
        let response = client.request("thread/turns/list", json!({
            "threadId":binding.thread_id,"limit":50,"cursor":null,
            "sortDirection":"desc","itemsView":"notLoaded"
        })).await.map_err(RpcFailure::code)?;
        let turns = response["data"].as_array().filter(|a| a.len() <= 50).ok_or("invalid_codex_response")?;
        if let Some(turn) = turns.iter().find(|t| terminal(t)) {
            checkpoint.last_reconciled_turn = Some(turn["id"].as_str().ok_or("invalid_codex_response")?.to_owned());
            self.ledger.record_completion(checkpoint, vec![]).map_err(|_| "ledger_unavailable")?;
        }
        Ok(())
    }

    pub(super) async fn recover_pending_history(&self) {
        let pending = std::mem::take(&mut *self.pending_history.lock().unwrap());
        for (id, (endpoint, generation)) in pending {
            let Some(client) = self.endpoints.lock().await.get(&endpoint)
                .filter(|entry| entry.generation == generation && entry.client.connected())
                .map(|entry| entry.client.clone())
            else {
                // A replacement connection schedules its own checkpoint on join.
                continue;
            };
            if let Err(code) = self.reconcile_history(&id, &client).await {
                if matches!(code, "binding_not_found" | "monitor_disabled" | "history_obsolete") {
                    continue;
                }
                tracing::debug!(code, "Codex Monitor history refresh failed");
                if client.connected() {
                    self.pending_history.lock().unwrap().entry(id).or_insert((endpoint, generation));
                }
            }
        }
    }

    async fn reconcile_history(&self, id: &str, client: &Arc<CodexEndpoint>) -> ControlResult<()> {
        let binding = self.binding_row(id)?;
        let (observed_turn, assistant) = self.states.read().await.get(id)
            .map(|state| (
                (state.turn_id.clone(), state.activity),
                state.metadata.cwd.as_deref().is_some_and(is_assistant_workdir),
            ))
            .ok_or("binding_not_found")?;
        if assistant {
            return Ok(());
        }
        let checkpoint = self
            .ledger
            .checkpoint(&binding.id)
            .map_err(|_| "ledger_unavailable")?;
        let initial = checkpoint
            .as_ref()
            .is_none_or(|c| c.bound_at_ms != binding.bound_at_ms);
        let watermark = checkpoint
            .as_ref()
            .and_then(|c| c.last_reconciled_turn.as_deref());
        let mut cursor: Option<String> = None;
        let mut scanned = 0;
        let mut completed = Vec::new();
        let mut missed_pages = Vec::new();
        let mut latest = None;
        let mut found_boundary = initial;
        let mut more;
        loop {
            let page = client
                .request(
                    "thread/turns/list",
                    json!({
                        "threadId":binding.thread_id,"limit":50,"cursor":cursor,
                        "sortDirection":"desc","itemsView":"notLoaded",
                    }),
                )
                .await
                .map_err(RpcFailure::code)?;
            let turns = page["data"].as_array().ok_or("invalid_codex_response")?;
            if turns.len() > 50 {
                return Err("invalid_codex_response");
            }
            if scanned == 0 {
                latest = turns.first().cloned();
            }
            let start = completed.len();
            let mut needed = 0;
            for (index, turn) in turns.iter().enumerate() {
                scanned += 1;
                let id = turn["id"].as_str().ok_or("invalid_codex_response")?;
                if !initial && Some(id) == watermark {
                    found_boundary = true;
                    break;
                }
                if !terminal(turn) {
                    continue;
                }
                // When binding an empty/active conversation there is no terminal
                // anchor yet. Do not include completions older than the binding.
                if !initial
                    && watermark.is_none()
                    && turn["completedAt"]
                        .as_i64()
                        .is_some_and(|t| t < binding.bound_at_ms / 1000)
                {
                    found_boundary = true;
                    break;
                }
                if turn["status"] == "completed" {
                    needed = index + 1;
                }
                completed.push(turn.clone());
            }
            if !initial && needed > 0 {
                missed_pages.push((cursor.clone(), needed, start..completed.len()));
            }
            let next = page["nextCursor"].as_str().map(str::to_owned);
            more = next.is_some();
            if initial || found_boundary || !more || scanned >= 200 {
                break;
            }
            if next == cursor || turns.is_empty() {
                return Err("invalid_codex_response");
            }
            cursor = next;
        }
        // Hydrate replies only for a recoverable interval. A backlog or gap
        // cannot be delivered, so it must not cause repeated downloads.
        if found_boundary || (!more && watermark.is_none()) {
            for (cursor, needed, range) in missed_pages {
                let replies = client.request("thread/turns/list", json!({
                    "threadId":binding.thread_id,"limit":needed,"cursor":cursor,
                    "sortDirection":"desc","itemsView":"summary",
                })).await.map_err(RpcFailure::code)?;
                let replies = replies["data"].as_array().ok_or("invalid_codex_response")?;
                // A new turn can arrive between reads. Never associate by index.
                for turn in &mut completed[range] {
                    if turn["status"] == "completed" {
                        *turn = replies.iter().find(|r| r["id"] == turn["id"] && r["status"] == turn["status"])
                            .ok_or("history_changed")?.clone();
                    }
                }
            }
        }
        // The network reads above run without holding the mutation lock. Commit
        // against the current binding and checkpoint, never the old state.
        let operation = self.operations.lock().await;
        if !self.endpoints.lock().await.get(&binding.endpoint_id)
            .is_some_and(|endpoint| Arc::ptr_eq(&endpoint.client, client) && client.connected()) {
            return Err("history_obsolete");
        }
        if self.settings.load_message_connectors().map_err(|_| "settings_unavailable")?
            .disabled_monitors.contains(&binding.endpoint_id) {
            return Err("monitor_disabled");
        }
        let current = self.binding_row(id)?;
        if current.bound_at_ms != binding.bound_at_ms || current.revision != binding.revision
            || self.ledger.checkpoint(id).map_err(|_| "ledger_unavailable")? != checkpoint {
            return Err("binding_conflict");
        }
        let mut history_error = None;
        let mut changed = false;
        if initial {
            // Establish a baseline; binding is never a request to send old results.
            self.ledger
                .record_completion(
                    CodexCheckpointRow {
                        binding_id: binding.id,
                        binding_revision: binding.revision,
                        last_reconciled_turn: completed
                            .first()
                            .and_then(|t| t["id"].as_str())
                            .map(str::to_owned),
                        bound_at_ms: binding.bound_at_ms,
                        reconcile_status: "current".into(),
                    },
                    vec![],
                )
                .map_err(|_| "ledger_unavailable")?;
        } else if !found_boundary && (more || watermark.is_some()) {
            let code = if more {
                "history_backlog"
            } else {
                "history_gap"
            };
            history_error = Some(code);
            let mut checkpoint = checkpoint.ok_or("ledger_unavailable")?;
            checkpoint.reconcile_status = code.into();
            self.ledger
                .record_completion(checkpoint, vec![])
                .map_err(|_| "ledger_unavailable")?;
        } else if !completed.is_empty() {
            changed = true;
            let mut recovered = self.states.read().await.get(id).cloned().ok_or("binding_not_found")?;
            // Oldest first: a crash can resume from the last fully committed turn.
            for turn in completed.iter().rev() {
                recovered.turn_id = None;
                recovered.final_answer = None;
                apply_turn(&mut recovered, turn);
                self.record_turn_completion(&recovered, true).await?;
            }
        }
        let mut affected = None;
        if let Some(state) = self.states.write().await.get_mut(id) {
            let before = state.clone();
            if state.turn_id == observed_turn.0 && state.activity == observed_turn.1
                && !matches!(state.activity, CodexActivityV1::Active | CodexActivityV1::WaitingApproval | CodexActivityV1::WaitingInput) {
                if let Some(turn) = latest.as_ref() { apply_turn(state, turn); }
            }
            if let Some(code) = history_error {
                state.error_code = Some(code.into());
            }
            permissions(state);
            if *state != before {
                changed = true;
                affected = state.binding.session.clone();
            }
        }
        drop(operation);
        if let Some(key) = affected { self.synchronize_attention_for(Some(&[key].into_iter().collect())).await; }
        if changed {
            self.publisher.publish(ApplicationStateApiV1::CodexV1);
        }
        Ok(())
    }

    pub(super) async fn record_turn_completion(
        &self,
        state: &CodexStateV1,
        reconciled: bool,
    ) -> ControlResult<()> {
        if state.metadata.cwd.as_deref().is_some_and(is_assistant_workdir) {
            return Ok(());
        }
        let Some(turn_id) = state.turn_id.as_ref() else {
            return Err("invalid_codex_response");
        };
        if !matches!(
            state.activity,
            CodexActivityV1::Completed | CodexActivityV1::Failed | CodexActivityV1::Interrupted
        ) {
            return Ok(());
        }
        let binding = self.binding_row(&state.binding.binding_id)?;
        let revision = state
            .binding
            .revision
            .try_into()
            .map_err(|_| "invalid_revision")?;
        if binding.revision != revision {
            return Err("binding_conflict");
        }
        let config = self.config.read().await.clone();
        if !config.enabled {
            return Err("control_disabled");
        }
        let now = now_ms();
        let session_name = if let Some(key) = &state.binding.session {
            self.sessions.display_name(key).await
        } else {
            None
        };
        let target = config
            .endpoints
            .iter()
            .find(|e| e.id == state.binding.endpoint_id)
            .ok_or("endpoint_not_found")?
            .execution_target_id
            .clone();
        let body = completion_body(state, session_name.as_deref(), &target);
        let notice = |channel: &str, destination_key: String, body: String| CodexNotificationRow {
            id: format!(
                "notification-{:x}",
                Sha256::digest(
                    serde_json::to_vec(&(
                        &binding.owner_host_id,
                        &binding.endpoint_id,
                        &binding.thread_id,
                        turn_id,
                        channel,
                        &destination_key,
                    ))
                    .expect("notification identity serialization")
                )
            ),
            binding_id: binding.id.clone(),
            binding_revision: revision,
            turn_id: turn_id.clone(),
            channel: channel.into(),
            destination_key,
            bot_id: None,
            chat_id: None,
            sender_host_id: None,
            sender_generation: None,
            status: "pending".into(),
            provider_message_id: None,
            body_digest: format!("{:x}", Sha256::digest(body.as_bytes())),
            bounded_body: Some(body),
            created_at_ms: now,
            expires_at_ms: now.saturating_add(24 * 60 * 60 * 1000),
            error_code: None,
        };
        let connector_settings = self
            .settings
            .load_message_connectors()
            .map_err(|_| "settings_unavailable")?;
        let routes = connector_settings.routes_for(&binding.endpoint_id, &binding.thread_id);
        let routed = |provider| connector_settings.governs(&binding.endpoint_id,&binding.thread_id,provider);
        let mut notifications = Vec::new();
        for route in &routes {
            let Some(connector) = connector_settings
                .connectors
                .iter()
                .find(|c| c.id == route.connector_id && c.enabled)
            else {
                continue;
            };
            let publication = ConnectorPublicationV1 {
                connector_id: connector.id.clone(),
                destination_ref: route.destination_ref.clone(),
                endpoint_id: binding.endpoint_id.clone(),
                thread_id: binding.thread_id.clone(),
                turn_id: turn_id.clone(),
                event_kind: match state.activity {
                    CodexActivityV1::Completed => "completed",
                    CodexActivityV1::Failed => "failed",
                    _ => "interrupted",
                }
                .into(),
                thread_name: state.thread_name.clone().unwrap_or_else(|| "未命名".into()),
                text: bounded_text(
                    state
                        .final_answer
                        .as_deref()
                        .unwrap_or("请在原会话查看本轮结果。"),
                    3500,
                ),
            };
            let mut row = notice(
                super::connector_monitor::connector_channel(connector.provider),
                format!("connector:{}", publication.stream_id()),
                serde_json::to_string(&publication).map_err(|_| "invalid_publication")?,
            );
            row.sender_host_id = Some(connector.host_id.clone());
            notifications.push(row);
        }
        if config.telegram.enabled
            && !routed(polar_station_settings::ConnectorProviderKind::Telegram)
        {
            if let Some(destination) = config
                .telegram
                .destinations
                .iter()
                .find(|d| Some(&d.id) == binding.telegram_destination_ref.as_ref())
            {
                // Snapshot provider identity as well as the human-facing reference.
                let key = serde_json::to_string(destination).map_err(|_| "invalid_destination")?;
                let mut row = notice("telegram", key, body.clone());
                row.bot_id = Some(destination.bot_id);
                row.chat_id = Some(destination.chat_id);
                notifications.push(row);
            }
        }
        if config.imessage_enabled
            && binding.imessage_enabled
            && !routed(polar_station_settings::ConnectorProviderKind::Imessage)
        {
            if let Some(destination) = &config.imessage_sender {
                let key = serde_json::to_string(destination).map_err(|_| "invalid_destination")?;
                let mut text: String = body.chars().take(1200).collect();
                if body.chars().count() > 1200 {
                    text.pop();
                    text.push('…');
                }
                let mut row = notice("imessage", key, text);
                row.sender_host_id = Some(destination.host_id.clone());
                row.sender_generation = Some(destination.sender_generation.clone());
                notifications.push(row);
            }
        }
        let mut checkpoint = CodexCheckpointRow {
            binding_id: binding.id,
            binding_revision: revision,
            last_reconciled_turn: Some(turn_id.clone()),
            bound_at_ms: binding.bound_at_ms,
            reconcile_status: "current".into(),
        };
        if !reconciled {
            if let Some(previous) = self
                .ledger
                .checkpoint(&checkpoint.binding_id)
                .map_err(|_| "ledger_unavailable")?
            {
                if previous.bound_at_ms == checkpoint.bound_at_ms
                    && (previous.reconcile_status != "current"
                        || self.pending_history.lock().unwrap().contains_key(&checkpoint.binding_id))
                {
                    // A new live result can be delivered, but cannot certify an
                    // unobserved interval or move its recovery watermark.
                    checkpoint = previous;
                }
            }
        }
        let id = format!(
            "codex-{:x}",
            Sha256::digest(
                serde_json::to_vec(&(
                    &state.binding.owner_host_id,
                    &state.binding.endpoint_id,
                    &state.binding.thread_id,
                    turn_id,
                ))
                .expect("completion identity")
            )
        );
        let mut summary = match state.activity {
            CodexActivityV1::Completed => state
                .final_answer
                .as_deref()
                .map(str::trim)
                .filter(|answer| !answer.is_empty())
                .unwrap_or("The turn finished without a final reply."),
            CodexActivityV1::Failed => "The turn failed.",
            _ => "The turn was interrupted.",
        }
        .to_owned();
        if summary.len() > 4096 {
            let mut end = 4093;
            while !summary.is_char_boundary(end) {
                end -= 1;
            }
            summary.truncate(end);
            summary.push('…');
        }
        let completion = CodexCompletion {
            id: InboxMessageId::new(id).map_err(|_| "invalid_completion")?,
            origin: CodexCompletionOrigin {
                owner_host_id: state.binding.owner_host_id.clone(),
                endpoint_id: state.binding.endpoint_id.clone(),
                thread_id: state.binding.thread_id.clone(),
                turn_id: turn_id.clone(),
                binding_id: state.binding.binding_id.clone(),
                binding_revision: state.binding.revision,
                execution_target_id: target,
                tmux_session_id: state
                    .binding
                    .session
                    .as_ref()
                    .map(|s| s.tmux_session_id.clone()),
            },
            status: match state.activity {
                CodexActivityV1::Completed => CodexCompletionStatus::Completed,
                CodexActivityV1::Failed => CodexCompletionStatus::Failed,
                CodexActivityV1::Interrupted => CodexCompletionStatus::Interrupted,
                _ => return Err("invalid_completion"),
            },
            summary: summary.trim().into(),
            session_title: state.thread_name.as_deref().map(str::trim)
                .filter(|name| !name.is_empty()).map(|name| bounded_text(name, 192)),
            source_verified: state.metadata.cwd.is_some(),
            created_at_ms: now.max(0) as u64,
        };
        use super::application_state::DeliveryChannel;
        let channels = notifications.iter().map(|row| {
            if row.destination_key.starts_with("connector:") { DeliveryChannel::Connector }
            else if row.channel == "telegram" { DeliveryChannel::Telegram }
            else { DeliveryChannel::Imessage }
        }).collect::<std::collections::BTreeSet<_>>();
        let snapshot = self.snapshot_sink.get().filter(|_| !reconciled).map(|sink| {
            let origin = &completion.origin;
            (sink,super::inbox_service::NoticeSnapshotOrigin {
                id: format!("codex:{}:{}", origin.owner_host_id, completion.id.as_str()),
                target: origin.execution_target_id.clone(),
                session: origin.tmux_session_id.clone(),
                instance: None,
                codex: Some(origin.clone()),
                created_at_ms: completion.created_at_ms,
            })
        });
        let admitted=self.ledger
            .record_completion_with_inbox(checkpoint, notifications, Some(completion))
            .map_err(|_| "ledger_unavailable")?;
        if !admitted {return Ok(());}
        self.publisher.publish(ApplicationStateApiV1::InboxV1);
        for channel in channels {
            self.publisher.work(channel);
        }
        if let Some((sink,origin)) = snapshot {
            super::inbox_service::offer_snapshot(sink,origin);
        }
        Ok(())
    }

    pub(super) async fn completion_page(
        &self,
        endpoint: Option<&str>,
        before: Option<CodexCompletionCursor>,
        limit: u16,
    ) -> ControlResult<CodexResultV1> {
        let limit = usize::from(limit);
        let mut records = Vec::new();
        let mut cursor = before;
        let mut assistant_sources = BTreeMap::new();
        while records.len() <= limit {
            let batch = self.ledger
                .completion_page_with_notifications(cursor, 33, &self.owner, endpoint)
                .map_err(|_| "ledger_unavailable")?;
            cursor = batch.last().map(|row| CodexCompletionCursor {
                created_at_ms: row.completion.created_at_ms,
                id: row.completion.id.clone(),
            });
            let exhausted = batch.len() < 33;
            let sources: BTreeSet<_> = batch.iter().map(|row| {
                let origin = &row.completion.origin;
                (origin.endpoint_id.clone(), origin.thread_id.clone())
            }).filter(|source| !assistant_sources.contains_key(source)).collect();
            assistant_sources.extend(futures_util::future::join_all(sources.into_iter().map(|source| Box::pin(async move {
                let is_assistant = self.is_columbus_assistant(&source.0, &source.1).await;
                (source, is_assistant)
            }))).await);
            records.extend(batch.into_iter().filter(|row| {
                let origin = &row.completion.origin;
                !assistant_sources[&(origin.endpoint_id.clone(), origin.thread_id.clone())]
            }));
            if exhausted {
                break;
            }
        }
        let more = records.len() > limit;
        records.truncate(limit);
        let next_before = if more {
            records.last().map(|r| CodexCompletionCursor {
                created_at_ms: r.completion.created_at_ms,
                id: r.completion.id.clone(),
            })
        } else {
            None
        };
        let completions = records
            .into_iter()
            .map(|record| {
                let completion = record.completion;
                let deliveries = record
                    .notifications
                    .into_iter()
                    .map(|row| {
                        let (status, label) = match (row.channel.as_str(), row.status.as_str()) {
                            ("imessage", "sent") => (
                                "sent_to_messages",
                                "Accepted by Messages; delivery is not confirmed",
                            ),
                            (_, "sent") => ("sent", "Sent"),
                            (_, "pending") => ("pending", "Waiting to send"),
                            (_, "sending") => ("sending", "Sending"),
                            (_, "awaiting_receipt") => {
                                ("awaiting_receipt", "Checking original send receipt")
                            }
                            (_, "failed") => ("failed", "Send failed"),
                            (_, "expired") => ("expired", "Expired"),
                            _ => ("unknown", "Send result unknown; no automatic resend"),
                        };
                        CodexDeliveryProjectionV1 {
                            channel: row.channel,
                            status: status.into(),
                            label: label.into(),
                            created_at_ms: row.created_at_ms.max(0) as u64,
                            error_code: row.error_code,
                        }
                    })
                    .collect();
                CodexCompletionProjectionV1 {
                    completion,
                    deliveries,
                }
            })
            .collect();
        Ok(CodexResultV1::Completions {
            completions,
            next_before,
        })
    }
}

fn completion_reply_page(
    turn_id: &str,
    cursor: CodexCompletionReplyCursorV1,
    response: &Value,
) -> ControlResult<CodexCompletionReplyPageV1> {
    let entries = response["data"]
        .as_array()
        .filter(|items| items.len() <= CODEX_COMPLETION_REPLY_ITEM_LIMIT)
        .ok_or("invalid_codex_response")?;
    let start = usize::from(cursor.item_index);
    if start > entries.len() || (cursor.byte_offset > 0 && start == entries.len()) {
        return Err("invalid_cursor");
    }
    let mut parts = Vec::new();
    let mut remaining = REPLY_PAGE_BYTES;
    for (index, entry) in entries.iter().enumerate().skip(start) {
        let item = &entry["item"];
        let offset = if index == start {
            cursor.byte_offset as usize
        } else {
            0
        };
        let text = (entry["turnId"] == turn_id
            && item["type"] == "agentMessage"
            && (item["phase"].is_null() || item["phase"] == "final_answer"))
            .then(|| item["text"].as_str())
            .flatten()
            .filter(|text| !text.trim().is_empty());
        let Some(text) = text else {
            if offset > 0 {
                return Err("invalid_cursor");
            }
            continue;
        };
        if offset >= text.len() || !text.is_char_boundary(offset) {
            return Err("invalid_cursor");
        }
        let mut end = text.len().min(offset.saturating_add(remaining));
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if end > offset {
            parts.push(CodexCompletionReplyPartV1 {
                text: text[offset..end].to_owned(),
                continues_message: offset > 0,
            });
            remaining -= end - offset;
        }
        if end < text.len() {
            return Ok(CodexCompletionReplyPageV1 {
                parts,
                next: Some(CodexCompletionReplyCursorV1 {
                    provider_cursor: cursor.provider_cursor,
                    item_index: index as u8,
                    byte_offset: u32::try_from(end).map_err(|_| "invalid_codex_response")?,
                }),
            });
        }
    }
    let next = response["nextCursor"]
        .as_str()
        .filter(|next| {
            !next.is_empty()
                && next.len() <= 1024
                && Some(*next) != cursor.provider_cursor.as_deref()
        })
        .map(|next| CodexCompletionReplyCursorV1 {
            provider_cursor: Some(next.to_owned()),
            ..Default::default()
        });
    Ok(CodexCompletionReplyPageV1 { parts, next })
}

fn terminal(turn: &Value) -> bool {
    matches!(
        turn["status"].as_str(),
        Some("completed" | "failed" | "interrupted")
    )
}

fn completion_body(state: &CodexStateV1, session_name: Option<&str>, target: &str) -> String {
    let (status, answer) = match state.activity {
        CodexActivityV1::Completed => (
            "已完成",
            state
                .final_answer
                .as_deref()
                .unwrap_or("本轮已完成，未取得最终答复。"),
        ),
        CodexActivityV1::Failed => ("失败", "本轮执行失败，请在原会话查看详情。"),
        CodexActivityV1::Interrupted => ("已中断", "本轮执行已中断。"),
        _ => ("状态未知", "请在原会话查看详情。"),
    };
    let name = state.thread_name.as_deref().unwrap_or("未命名");
    let terminal = state
        .binding
        .session
        .as_ref()
        .map(|session| {
            let name: String = session_name
                .unwrap_or("未命名")
                .chars()
                .filter(|c| !c.is_control())
                .take(120)
                .collect();
            format!("\ntmux：{name}（{}）", session.tmux_session_id)
        })
        .unwrap_or_default();
    bounded_text(
        &format!(
            "Polar Station · {status}\n会话：{name}\nID：{}\nHost：{target}{terminal}\n\n{answer}",
            state.binding.thread_id
        ),
        3500,
    )
}

/// Telegram counts UTF-16 units. Preserve Unicode scalar boundaries and mark truncation.
pub(super) fn bounded_text(text: &str, max_units: usize) -> String {
    let mut result = String::new();
    let mut units = 0;
    for ch in text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
    {
        if units + ch.len_utf16() > max_units {
            while units >= max_units {
                let Some(last) = result.pop() else {
                    return result;
                };
                units -= last.len_utf16();
            }
            result.push('…');
            return result;
        }
        units += ch.len_utf16();
        result.push(ch);
    }
    result
}
