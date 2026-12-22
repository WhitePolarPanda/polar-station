//! Source-side projection for explicit history batches. Interactive reads keep their own RPC.
use super::ColumbusStore;
use crate::services::{
    codex_conversation::list_items, codex_endpoint::CodexEndpoint,
    ssh_socket_forward::SshSocketForward,
};
use anyhow::{ensure, Context, Result};
use polar_station_session::discovery::SessionDocument;
use serde::{Deserialize, Serialize};

use std::time::Duration;

use polar_station_codex_inputs::{Batch, Request, Scan, LIMIT};

async fn scan(
    client: &CodexEndpoint,
    thread: &str,
    boundary: Option<&str>,
    cursor: Option<&str>,
) -> Result<Batch> {
    ensure!(
        client.ssh_forward().is_none(),
        "raw history requires a local endpoint"
    );
    let mut scan = Scan::new(boundary, cursor);
    loop {
        let page = match list_items(client, thread, scan.cursor()).await {
            Ok(page) => page,
            Err("codex_rejected") => return scan.rejected(),
            Err(code) => anyhow::bail!(code),
        };
        if !scan.push(&page)? {
            return Ok(scan.finish());
        }
    }
}

/// Private stdin/stdout command. No Host startup, local database or thread subscription.
pub async fn export_inputs(input: &[u8]) -> Result<Vec<u8>> {
    let req: Request = serde_json::from_slice(input)?;
    ensure!(
        req.socket.is_absolute() && !req.thread.is_empty(),
        "invalid source"
    );
    let (events, _rx) = tokio::sync::mpsc::channel(8);
    let batch = tokio::time::timeout(Duration::from_secs(12), async {
        let client = CodexEndpoint::connect(
            "columbus".into(),
            0,
            req.socket.to_str().context("invalid socket")?,
            events,
            None,
        )
        .await
        .map_err(|_| anyhow::anyhow!("source unavailable"))?;
        scan(
            &client,
            &req.thread,
            req.boundary.as_deref(),
            req.cursor.as_deref(),
        )
        .await
    })
    .await??;
    let out = serde_json::to_vec(&batch)?;
    ensure!(out.len() <= LIMIT, "history batch too large");
    Ok(out)
}

async fn remote(
    client: &CodexEndpoint,
    forward: &SshSocketForward,
    thread: &str,
    progress: &Progress,
) -> Result<Batch> {
    let request = Request {
        socket: forward
            .remote_unix_socket()
            .context("missing history source")?
            .to_owned(),
        thread: thread.to_owned(),
        boundary: progress.boundary.clone(),
        cursor: progress.cursor.clone(),
    };
    let reply = forward
        .exec_with_input(
            crate::services::target_tools::input_filter::ensure_ready(
                &client.input_filter,
                forward,
            )
            .await?,
            &serde_json::to_vec(&request)?,
            Duration::from_secs(16),
            LIMIT,
        )
        .await?;
    ensure!(
        reply.exit == polar_ssh::SshCommandExit::Code(0),
        "remote Columbus input filter failed: {:?}",
        reply.exit
    );
    let batch: Batch = serde_json::from_slice(&reply.stdout)?;
    tracing::debug!(
        bytes = reply.stdout.len(),
        inputs = batch.inputs.len(),
        "Columbus SSH history batch"
    );
    Ok(batch)
}

// Completed scans keep the original plain key format. A partial scan must
// remember both ends of the interval as well as its next provider cursor.
#[derive(Default, Serialize, Deserialize)]
struct Progress {
    boundary: Option<String>,
    head: Option<String>,
    cursor: Option<String>,
}
impl Progress {
    fn load(saved: Option<&str>) -> Result<Self> {
        match saved.and_then(|s| s.strip_prefix("scan:")) {
            Some(json) => Ok(serde_json::from_str(json)?),
            None => Ok(Self {
                boundary: saved.map(str::to_owned),
                ..Self::default()
            }),
        }
    }
    fn advance(&mut self, batch: &Batch) -> Result<Option<String>> {
        ensure!(
            self.boundary.is_none() || batch.next.is_some() || batch.reached_boundary,
            "history boundary no longer present"
        );
        if self.head.is_none() {
            self.head.clone_from(&batch.head);
        }
        self.cursor.clone_from(&batch.next);
        if self.cursor.is_some() {
            return Ok(Some(format!("scan:{}", serde_json::to_string(self)?)));
        }
        Ok(self.head.clone().or_else(|| self.boundary.clone()))
    }
}

use super::super::codex_control::CodexControlService;
use polar_station_protocol::columbus::{
    ColumbusCommand, ColumbusResult, HistoryMode, HistoryScope,
};
use polar_station_settings::{CodexControlModeV1, CodexEndpointSettingsV1};
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
    time::Instant,
};
use uuid::Uuid;

// The desktop receives only a short-lived opaque ticket. Cursors and endpoint
// settings stay here. Never keep a client, assistant text or raw history page.
#[derive(Default)]
pub(super) struct Tasks(BTreeMap<Uuid, Ticket>);

struct Ticket {
    expires: Instant,
    reserved: Vec<HistoryScope>,
    task: Arc<tokio::sync::Mutex<Task>>,
}

impl Tasks {
    // Reserve under the existing short registry lock. Never hold this lock
    // during an RPC or while waiting for another desktop's task.
    fn reserve(&mut self, ticket: Uuid, selections: &[HistoryScope]) -> Result<()> {
        let now = Instant::now();
        ensure!(
            !self.0.values().any(|entry| entry.expires > now
                && entry.reserved.iter().any(|s| selections.contains(s))),
            "A selected source already has a scan in progress."
        );
        let entry = self
            .0
            .get_mut(&ticket)
            .filter(|e| e.expires > now)
            .context("history ticket expired")?;
        entry.reserved = selections.to_vec();
        Ok(())
    }
}

struct Task {
    principal: String,
    sources: BTreeMap<HistoryScope, CodexEndpointSettingsV1>,
    mode: Option<HistoryMode>,
    selected: VecDeque<HistoryScope>,
    pending: VecDeque<SessionDocument>,
    cursor: Option<String>,
    archived: bool,
    end_of_list: bool,
    step: u64,
    scanned: usize,
    skipped: usize,
    previous: Option<ColumbusResult>,
}

impl CodexControlService {
    pub async fn manual_history(
        &self,
        principal: &str,
        command: ColumbusCommand,
    ) -> Result<ColumbusResult> {
        let store = self.columbus.get().context("Columbus unavailable")?;
        let ticket = match &command {
            ColumbusCommand::HistorySources {} => {
                let config = self.config.read().await;
                ensure!(config.enabled, "Codex disabled");
                let sources: BTreeMap<_, _> = config
                    .endpoints
                    .iter()
                    .filter(|e| {
                        e.owner_host_id == self.owner
                            && e.control_mode != CodexControlModeV1::RemoteHost
                    })
                    .map(|e| {
                        (
                            HistoryScope {
                                host: e.execution_target_id.clone(),
                                endpoint: e.id.clone(),
                                harness: "codex".into(),
                            },
                            e.clone(),
                        )
                    })
                    .collect();
                let scopes = sources.keys().cloned().collect();
                let gaps = sources
                    .keys()
                    .filter(|s| {
                        store
                            .capture
                            .has_gap(super::endpoint_key(&self.owner, &s.endpoint))
                    })
                    .cloned()
                    .collect();
                let task = Task {
                    principal: principal.into(),
                    sources,
                    selected: Default::default(),
                    mode: None,
                    cursor: None,
                    pending: Default::default(),
                    archived: false,
                    end_of_list: false,
                    step: 0,
                    scanned: 0,
                    skipped: 0,
                    previous: None,
                };
                let mut tasks = store.history_tasks.lock().expect("history tasks");
                tasks.0.retain(|_, entry| entry.expires > Instant::now());
                // Unused chooser tickets may be evicted, never ongoing scans.
                if tasks.0.len() >= 16 {
                    let oldest = tasks
                        .0
                        .iter()
                        .filter(|(_, entry)| {
                            entry.reserved.is_empty() && entry.task.try_lock().is_ok()
                        })
                        .min_by_key(|(_, entry)| entry.expires)
                        .map(|(id, _)| *id)
                        .context("history busy")?;
                    tasks.0.remove(&oldest);
                }
                let ticket = polar_identity::generation::new_uuid_v7();
                tasks.0.insert(
                    ticket,
                    Ticket {
                        expires: Instant::now() + Duration::from_secs(1800),
                        task: Arc::new(tokio::sync::Mutex::new(task)),
                        reserved: Vec::new(),
                    },
                );
                return Ok(ColumbusResult::HistorySources {
                    ticket,
                    scopes,
                    gaps,
                });
            }
            ColumbusCommand::HistoryStart { ticket, .. }
            | ColumbusCommand::HistoryNext { ticket, .. }
            | ColumbusCommand::HistoryCancel { ticket } => *ticket,
            _ => anyhow::bail!("expected manual history operation"),
        };
        let (expires, handle) = store
            .history_tasks
            .lock()
            .expect("history tasks")
            .0
            .get(&ticket)
            .map(|entry| (entry.expires, entry.task.clone()))
            .context("history ticket expired")?;
        let mut task = handle.try_lock().context("history busy")?;
        ensure!(
            task.principal == principal && expires > Instant::now(),
            "history authorization expired"
        );
        match command {
            ColumbusCommand::HistoryCancel { .. } => {
                store
                    .history_tasks
                    .lock()
                    .expect("history tasks")
                    .0
                    .remove(&ticket);
                return Ok(task.report(ticket, true, "cancelled"));
            }
            ColumbusCommand::HistoryStart {
                selections, mode, ..
            } => {
                if task.step == 1 && task.mode == Some(mode) && task.selected.iter().eq(&selections)
                {
                    return task
                        .previous
                        .clone()
                        .context("history progress unavailable");
                }
                ensure!(
                    task.mode.is_none()
                        && (1..=16).contains(&selections.len())
                        && selections.iter().all(|s| task.sources.contains_key(s)),
                    "invalid history selection"
                );
                ensure!(
                    selections
                        .iter()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len()
                        == selections.len(),
                    "duplicate selection"
                );
                {
                    let config = self.config.read().await;
                    ensure!(
                        config.enabled
                            && selections
                                .iter()
                                .all(|s| config.endpoints.contains(&task.sources[s])),
                        "history source changed"
                    );
                    store
                        .history_tasks
                        .lock()
                        .expect("history tasks")
                        .reserve(ticket, &selections)?;
                }
                task.selected = selections.into();
                task.mode = Some(mode);
                return Ok(task.report(ticket, false, "ready"));
            }
            ColumbusCommand::HistoryNext { step, .. } => {
                if step.checked_add(1) == Some(task.step) && step != 0 {
                    return task
                        .previous
                        .clone()
                        .context("history progress unavailable");
                }
                ensure!(
                    step == task.step && step < 10000 && !task.selected.is_empty(),
                    "stale history step"
                );
            }
            _ => anyhow::bail!("invalid history operation"),
        }
        let scope = task
            .selected
            .front()
            .context("missing history source")?
            .clone();
        let endpoint = task
            .sources
            .get(&scope)
            .context("missing endpoint")?
            .clone();
        {
            let config = self.config.read().await;
            ensure!(
                config.enabled && config.endpoints.contains(&endpoint),
                "history source changed"
            );
        }
        let _slot = store.history_slots.try_acquire().context("history busy")?;
        let client = self
            .endpoint(&scope.endpoint)
            .await
            .map_err(anyhow::Error::msg)?;
        ensure!(
            self.endpoints
                .lock()
                .await
                .get(&scope.endpoint)
                .is_some_and(
                    |entry| entry.settings == endpoint && Arc::ptr_eq(&entry.client, &client)
                ),
            "history endpoint changed"
        );
        if task.pending.is_empty() && !task.end_of_list {
            let response = client.request("thread/list", serde_json::json!({
                "cursor":task.cursor,"limit":16,"sortKey":"updated_at","sortDirection":"desc",
                "modelProviders":[],"sourceKinds":["cli","vscode","exec","appServer","unknown"],
                "archived":task.archived,"useStateDbOnly":true,
            })).await.map_err(|e| anyhow::anyhow!(e.code()))?;
            let rows = response["data"]
                .as_array()
                .filter(|v| v.len() <= 16)
                .context("invalid history list")?;
            let next: Option<String> = serde_json::from_value(response["nextCursor"].clone())?;
            ensure!(
                next.as_ref()
                    .is_none_or(|s| !s.is_empty() && s.len() <= 4096 && next != task.cursor),
                "invalid history list cursor"
            );
            let mut page = VecDeque::new();
            for row in rows {
                let id = row["id"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .context("invalid history thread")?;
                let path = row["cwd"].as_str();
                if path.is_some_and(super::is_assistant_workdir) {
                    continue;
                }
                let source = polar_station_session::discovery::SessionSource {
                    owner: self.owner.clone(),
                    endpoint: scope.endpoint.clone(),
                    thread: id.into(),
                };
                let mut doc = SessionDocument::new(
                    source,
                    row["name"]
                        .as_str()
                        .unwrap_or(id)
                        .chars()
                        .take(200)
                        .collect(),
                    scope.host.clone(),
                );
                doc.path = path.filter(|p| p.len() <= 4096).map(str::to_owned);
                page.push_back(doc);
            }
            task.pending = page;
            task.end_of_list = next.is_none();
            task.cursor = next;
        }
        let mut status = "scanning";
        if let Some(document) = task.pending.front().cloned() {
            let mode = task.mode.context("missing history mode")?;
            let permit = ManualHistoryBatch {
                store,
                client: &client,
                document,
            };
            match permit
                .execute(mode, Some((self, &endpoint, expires)))
                .await?
            {
                BatchState::More => {}
                BatchState::Complete => {
                    task.scanned += 1;
                    task.pending.pop_front();
                }
                BatchState::Missing => {
                    task.skipped += 1;
                    task.pending.pop_front();
                    status = "baseline_required";
                }
            }
        }
        if task.pending.is_empty() && task.end_of_list {
            task.end_of_list = false;
            if task.archived {
                task.selected.pop_front();
                if let Some(entry) = store
                    .history_tasks
                    .lock()
                    .expect("history tasks")
                    .0
                    .get_mut(&ticket)
                {
                    entry.reserved.retain(|s| s != &scope);
                }
            }
            task.archived = !task.archived;
        }
        let done = task.selected.is_empty();
        if done {
            status = if task.skipped == 0 {
                "finished"
            } else {
                "baseline_required"
            };
        }
        Ok(task.report(ticket, done, status))
    }
}

impl Task {
    fn report(&mut self, ticket: Uuid, done: bool, status: &str) -> ColumbusResult {
        self.step += 1;
        let result = ColumbusResult::HistoryProgress {
            ticket,
            step: self.step,
            scanned: self.scanned,
            skipped: self.skipped,
            done,
            status: status.into(),
        };
        self.previous = Some(result.clone());
        result
    }
}

enum BatchState {
    Complete,
    More,
    Missing,
}

/// A single authorized source and batch. Only the authenticated task can issue it.
pub(in crate::services) struct ManualHistoryBatch<'a> {
    store: &'a ColumbusStore,
    client: &'a CodexEndpoint,
    document: SessionDocument,
}

impl<'a> ManualHistoryBatch<'a> {
    

    

    async fn execute(
        self,
        mode: HistoryMode,
        authority: Option<(&CodexControlService, &CodexEndpointSettingsV1, Instant)>,
    ) -> Result<BatchState> {
        let Self {
            store,
            client,
            mut document,
        } = self;
        let key = document.source.uuid();
        let saved = store
            .access(move |_, docs| Ok(docs.metadata(key)?.and_then(|d| d.history_anchor)))
            .await?;
        let mut progress = Progress::load(saved.as_deref())?;
        if mode == HistoryMode::Incremental && progress.boundary.is_none() {
            return Ok(BatchState::Missing);
        }
        if mode == HistoryMode::Full && progress.cursor.is_none() {
            progress.boundary = None;
        }
        ensure!(client.connected(), "endpoint disconnected");
        let batch = match client.ssh_forward() {
            Some(forward) => remote(client, forward, &document.source.thread, &progress).await?,
            None => {
                scan(
                    client,
                    &document.source.thread,
                    progress.boundary.as_deref(),
                    progress.cursor.as_deref(),
                )
                .await?
            }
        };
        ensure!(client.connected(), "endpoint disconnected");
        ensure!(!batch.cursor_rejected, "rejected history cursor");
        ensure!(
            batch.next.is_none() || batch.next != progress.cursor,
            "repeated history cursor"
        );
        document.history_anchor = progress.advance(&batch)?;
        document.inputs = batch.inputs;
        if let Some((service, endpoint, expires)) = authority {
            let config = service.config.read().await;
            ensure!(
                expires > Instant::now() && config.enabled && config.endpoints.contains(endpoint),
                "history authorization expired"
            );
        }
        store.merge_inputs(document, Some(saved)).await?;
        Ok(if progress.cursor.is_some() {
            BatchState::More
        } else {
            BatchState::Complete
        })
    }
}

