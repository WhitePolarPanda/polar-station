//! One correlation ledger for all desktop control APIs. No native/UI ownership.
use polar_station_protocol::{
    AgentProviderV1, ClientApplicationMessage, ControlCenterCommandV1, ControlCenterIntentV1,
    DesktopSendError, LocalClientFrame, LocalHostFrame, QuickSessionKindV1, ResourcesCommandV1,
    SessionEditorRequestV1,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, time::Duration};
use tokio::time::Instant;

pub(super) const LIMIT: usize = 64;
const TIMEOUT: Duration = Duration::from_secs(8);
const FILE_COPY_TIMEOUT: Duration = Duration::from_secs(16 * 60);
const CODEX_NEW_RESUME_TIMEOUT: Duration = Duration::from_secs(15);
const CODEX_PREPARATION_TIMEOUT: Duration = Duration::from_secs(50);
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestFailure {
    pub request_id: String,
    pub api: String,
    pub code: String,
    pub message: String,
    pub outcome_unknown: bool,
}
#[derive(Debug)]
struct Pending {
    api: String,
    owner: Option<Value>,
    target: Option<Value>,
    deadline: Instant,
    writing: bool,
    scope: Vec<String>,
    stage: Option<String>,
    mutation: bool,
    ordered_mutation: bool,
    sequence: u64,
    queued: Option<LocalClientFrame>,
}
#[derive(Debug, Default)]
pub(super) struct Requests {
    pending: BTreeMap<String, Pending>,
    next_sequence: u64,
}
fn envelope(frame: &LocalClientFrame) -> Option<Value> {
    match frame {
        LocalClientFrame::Request { .. } | LocalClientFrame::ApplicationRequest { .. } => {
            serde_json::to_value(frame).ok()?.get("request").cloned()
        }
        _ => None,
    }
}
/// Independent creations have independent operation identities. Operations on an
/// existing Thread share its key across Resume, Rename and End.
fn conflict_scope(frame: &LocalClientFrame) -> Vec<String> {
    use ControlCenterIntentV1::*;
    let LocalClientFrame::ApplicationRequest {
        request: ClientApplicationMessage::ControlCenterV1(request),
    } = frame
    else {
        return Vec::new();
    };
    let key = |parts: &[&str]| serde_json::to_string(parts).expect("strings serialize");
    match &request.command {
        ControlCenterCommandV1::SubmitIntent { intent } => match intent {
            CreateAgentSession {
                endpoint_id: Some(endpoint),
                session_id,
                session_ids,
                ..
            } if session_id.is_some() || !session_ids.is_empty() => session_ids
                .iter()
                .chain(session_id.iter())
                .map(|id| key(&["thread", endpoint, id]))
                .collect(),
            EndAgentSession {
                endpoint_id,
                thread_id,
                ..
            }
            | RenameAgentSession {
                endpoint_id,
                thread_id,
                ..
            }
            | RestartCodex { endpoint_id, thread_id, .. } => vec![key(&["thread", endpoint_id, thread_id])],
            CreateAgentSession { .. }
            | QuickCreateSession { .. }
            | CreateCodexSession { .. }
            | CreateSession { .. } => vec![key(&["create", &request.request_id])],
            _ => Vec::new(),
        },
        _ => Vec::new(),
    }
}
impl Pending {
    fn precedes(&self, next: &Self) -> bool {
        self.ordered_mutation
            && next.ordered_mutation
            && self.api == next.api
            && self.sequence < next.sequence
            && ((self.scope.is_empty() && next.scope.is_empty())
                || self.scope.iter().any(|key| next.scope.contains(key)))
    }
}
impl Requests {
    pub fn admit(
        &mut self,
        frame: &LocalClientFrame,
        now: Instant,
    ) -> Result<Option<String>, DesktopSendError> {
        let Some(v) = envelope(frame) else {
            return Ok(None);
        };
        let id = v["request_id"]
            .as_str()
            .ok_or(DesktopSendError::InvalidRequest)?
            .to_owned();
        if self.pending.contains_key(&id) {
            return Err(DesktopSendError::InvalidRequest);
        }
        if self.pending.len() >= LIMIT {
            return Err(DesktopSendError::QueueFull);
        }
        let command = &v["command"];
        let verb = command["kind"]
            .as_str()
            .or_else(|| command["type"].as_str())
            .unwrap_or("");
        let review = matches!(verb, "ask" | "continue_review" | "refine");
        let columbus_read = matches!(frame,LocalClientFrame::ApplicationRequest{request:ClientApplicationMessage::ColumbusV1(_)}) && !review;
        let (timeout, order_with_mutations) = match frame {
            LocalClientFrame::ApplicationRequest { request: ClientApplicationMessage::ResourcesV1(request) }
                if matches!(request.command, ResourcesCommandV1::FileBrowser { .. }) =>
            {
                // Copies are independent of other desktop writes. Cancellation must
                // be delivered while the original request still owns its response.
                let timeout = match command["request"]["kind"].as_str() {
                    Some("download" | "confirm_upload" | "prepare_upload" | "prepare_local_upload") => FILE_COPY_TIMEOUT,
                    Some("cancel_transfer") => TIMEOUT,
                    _ => Duration::from_secs(45),
                };
                (timeout, false)
            }
            LocalClientFrame::ApplicationRequest { request: ClientApplicationMessage::ResourcesV1(request) }
                if matches!(request.command, ResourcesCommandV1::ResolveFileOpen { .. } | ResourcesCommandV1::PlanFileAccess { .. }) =>
            {
                // Either operation can wait for the same SFTP copy as File Browser.
                (FILE_COPY_TIMEOUT, false)
            }
            LocalClientFrame::ApplicationRequest{request:ClientApplicationMessage::ColumbusV1(_)} => (if review {Duration::from_secs(420)} else {Duration::from_secs(30)},false),
            LocalClientFrame::ApplicationRequest {
                request: ClientApplicationMessage::ControlCenterV1(request),
            } => match &request.command {
                // The Host allows 90 s for a manual PIV unlock, then checks the connection.
                ControlCenterCommandV1::SubmitIntent {
                    intent: ControlCenterIntentV1::CheckConnection { polar: false, .. },
                } => (Duration::from_secs(110), false),
                ControlCenterCommandV1::SessionEditor {
                    request: SessionEditorRequestV1::UpgradeHistory { .. },
                } => (Duration::from_secs(120), false),
                ControlCenterCommandV1::SessionEditor { request }
                    if let Some(deadline) = request.ssh_interaction_timeout() =>
                    (deadline, false),
                ControlCenterCommandV1::SessionEditor {
                    // Touch ID allows 45 seconds and must not hold the editor write queue.
                    request: SessionEditorRequestV1::ReleaseSshKey { .. },
                } => (Duration::from_secs(55), false),
                ControlCenterCommandV1::SessionEditor {
                    request: SessionEditorRequestV1::DiscoverSshHostKey { .. },
                } => (Duration::from_secs(20), false),
                ControlCenterCommandV1::SessionEditor {
                    request: SessionEditorRequestV1::InstallReplacementSshKey { .. }
                        | SessionEditorRequestV1::RevokePreviousSshKey { .. },
                } => (Duration::from_secs(90), false),
                // The Host already serializes daemon starts. A readiness request
                // must be able to recover while another desktop write awaits a reply.
                ControlCenterCommandV1::SessionEditor {
                    request: SessionEditorRequestV1::EnsureLocalCodex { .. },
                } => (CODEX_PREPARATION_TIMEOUT, false),
                ControlCenterCommandV1::SubmitIntent {
                    intent:
                        ControlCenterIntentV1::CreateCodexSession { .. }
                        | ControlCenterIntentV1::RestartCodex { .. }
                        | ControlCenterIntentV1::CreateAgentSession {
                            provider: AgentProviderV1::Codex,
                            ..
                        }
                        | ControlCenterIntentV1::QuickCreateSession {
                            kind: QuickSessionKindV1::Codex,
                            ..
                        },
                } => (CODEX_NEW_RESUME_TIMEOUT, true),
                _ => (TIMEOUT, true),
            },
            _ => (TIMEOUT, true),
        };
        // Unknown commands are conservatively effectful, never safe to replay.
        let mutation = if columbus_read { false } else if verb == "session_editor" {
            !serde_json::from_value::<SessionEditorRequestV1>(command["request"].clone())
                .is_ok_and(|request| request.is_read_only())
        } else {
            !matches!(
                verb,
                "get_sender_status"
                    | "get_sender_settings"
                    | "get_host"
                    | "get_snapshot"
                    | "list_execution_targets"
                    | "list_sessions"
                    | "list_windows"
                    | "list_panes"
                    | "list_clients"
                    | "get_companion_pairing"
                    | "get_projection"
                    | "get_ui"
                    | "get_settings"
                    | "get_bindings"
                    | "get_session_bindings"
                    | "get_binding"
                    | "get_completions"
                    | "get_receipt"
                    | "get_page"
                    | "list_history"
                    | "list_loaded"
                    | "read_history_detail"
                    | "read_thread"
                    | "read_directory"
                    | "get_telegram_status"
                    | "get_log_tail"
                    | "get_codex_notify_status"
                    | "snapshot"
                    | "prepare_attach"
            )
        };
        self.next_sequence = self
            .next_sequence
            .checked_add(1)
            .ok_or(DesktopSendError::Unavailable)?;
        self.pending.insert(
            id.clone(),
            Pending {
                api: v["api"].as_str().unwrap_or("tmux_v1").into(),
                owner: v.get("owner_host_id").cloned(),
                target: v.get("execution_target").cloned(),
                deadline: now + timeout,
                writing: false,
                scope: conflict_scope(frame),
                stage: None,
                mutation,
                ordered_mutation: mutation && order_with_mutations,
                sequence: self.next_sequence,
                queued: None,
            },
        );
        Ok(Some(id))
    }
    pub fn len(&self) -> usize {
        self.pending.len()
    }
    pub fn disconnect(&mut self, message: &str) -> Vec<RequestFailure> {
        std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(id, p)| failure(&id, &p, "connection_lost", message))
            .collect()
    }
    pub fn rollback(&mut self, id: &str) {
        self.pending.remove(id);
    }
    pub fn writing(&mut self, frame: &LocalClientFrame) -> bool {
        let Some(v) = envelope(frame) else {
            return true;
        };
        let Some(id) = v["request_id"].as_str() else {
            return false;
        };
        let Some(p) = self.pending.get(id) else {
            return false;
        };
        if p.deadline <= Instant::now() {
            return false;
        }
        let blocked = self.pending.values().any(|other| other.precedes(p));
        let p = self.pending.get_mut(id).expect("checked request");
        if blocked {
            p.queued = Some(frame.clone());
            return false;
        }
        p.writing = true;
        true
    }
    pub fn next_write(&mut self) -> Option<LocalClientFrame> {
        let id = self
            .pending
            .iter()
            .filter(|(_, p)| {
                p.queued.is_some()
                    && p.deadline > Instant::now()
                    && !self.pending.values().any(|other| other.precedes(p))
            })
            .min_by_key(|(_, p)| p.sequence)
            .map(|(id, _)| id.clone())?;
        let p = self.pending.get_mut(&id)?;
        p.writing = true;
        p.queued.take()
    }
    pub fn cancel(&mut self, id: &str) -> Option<RequestFailure> {
        let p = self.pending.remove(id)?;
        Some(failure(
            id,
            &p,
            "request_cancelled",
            "The caller cancelled this request.",
        ))
    }
    pub fn deadline(&self) -> Option<Instant> {
        self.pending.values().map(|p| p.deadline).min()
    }
    pub fn expire(&mut self, now: Instant) -> Vec<RequestFailure> {
        let mut failures = Vec::new();
        self.pending.retain(|id, p| {
            if p.deadline > now { return true; }
            let stage = if p.writing { "Timed out waiting for the Host reply." } else { "Timed out before transmission." };
            tracing::warn!(target:"polar_station_operation", event="request_retired", request_id=id.as_str(), attempt=p.sequence, stage);
            let detail=p.stage.as_ref().map(|stage|format!("Timed out while {stage}."));
            failures.push(failure(id, p, "request_timeout", detail.as_deref().unwrap_or(stage)));
            false
        });
        failures
    }
    pub fn progress(&mut self, attempt: u64, stage: String) {
        if stage.len() <= 120 && !stage.chars().any(char::is_control) {
            if let Some(p) = self
                .pending
                .values_mut()
                .find(|p| p.sequence == attempt && p.writing)
            {
                p.stage = Some(stage);
            }
        }
    }
    pub fn ticket(&self, frame: &LocalClientFrame) -> Option<(u64, Instant)> {
        let v = envelope(frame)?;
        let p = self.pending.get(v["request_id"].as_str()?)?;
        Some((p.sequence, p.deadline))
    }
    pub fn response_attempt(
        &mut self,
        frame: &LocalHostFrame,
        attempt: Option<u64>,
    ) -> Result<Option<bool>, &'static str> {
        if let Some(attempt) = attempt {
            if attempt == 0 || attempt > self.next_sequence {
                return Err("unknown transport attempt");
            }
            if !self.pending.values().any(|p| p.sequence == attempt) {
                return Ok(Some(false));
            }
            let v = serde_json::to_value(frame).map_err(|_| "invalid response")?;
            let id = v["response"]["request_id"]
                .as_str()
                .ok_or("missing response ID")?;
            if self.pending.get(id).is_none_or(|p| p.sequence != attempt) {
                return Err("response attempt mismatch");
            }
        }
        self.response(frame)
    }
    pub fn response(&mut self, frame: &LocalHostFrame) -> Result<Option<bool>, &'static str> {
        if !matches!(
            frame,
            LocalHostFrame::Response { .. } | LocalHostFrame::ApplicationResponse { .. }
        ) {
            return Ok(None);
        }
        let v = serde_json::to_value(frame).map_err(|_| "invalid response")?;
        let v = &v["response"];
        let id = v["request_id"].as_str().ok_or("missing request ID")?;
        let p = self.pending.get(id).ok_or("unsolicited response")?;
        if v["api"].as_str().unwrap_or("tmux_v1") != p.api
            || v.get("owner_host_id") != p.owner.as_ref()
            || v.get("execution_target") != p.target.as_ref()
        {
            return Err("response identity mismatch");
        }

        self.pending.remove(id);
        Ok(Some(true))
    }
}
fn failure(id: &str, p: &Pending, code: &str, message: &str) -> RequestFailure {
    let outcome_unknown = p.mutation && p.writing;
    let message = if outcome_unknown {
        format!("{message} Its outcome is unknown; refresh before retrying.")
    } else if p.mutation {
        format!("The request was not sent. {message}")
    } else {
        message.to_owned()
    };
    RequestFailure {
        request_id: id.into(),
        api: p.api.clone(),
        code: code.into(),
        message,
        outcome_unknown,
    }
}




