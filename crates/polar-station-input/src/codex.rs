//! Original Codex application protocol adapter. No terminal-write fallback.
use crate::{
    generic::Destination,
    input::Effect,
    terminal::{present, Selection},
    InputEngine,
};
use polar_station_protocol::{
    ClientApplicationMessage, CodexApiV1, CodexCommandV1, CodexRequestEnvelopeV1, CodexResultV1,
    CodexStateV1, CodexSubmissionStatusV1, HostApplicationMessage, LocalClientFrame, LocalHostFrame,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) enum Pending {
    Bindings(Selection),
    Settings(Selection),
    Thread(Box<ThreadLookup>),
    Resolved(Selection),
    Send(String),
    RetryReceipt {
        intent: String,
        owner: String,
        command: Box<CodexCommandV1>,
    },
}

pub(crate) struct ThreadLookup {
    selection: Selection,
    owner: String,
    endpoint: String,
    remaining: Vec<String>,
    bindings: Vec<CodexStateV1>,
}
impl Pending {
    fn selection(&self) -> Option<&Selection> {
        match self {
            Self::Bindings(s) | Self::Settings(s) | Self::Resolved(s) => Some(s),
            Self::Thread(lookup) => Some(&lookup.selection),
            Self::Send(_) | Self::RetryReceipt { .. } => None,
        }
    }
}
struct Request {
    owner: String,
    operation: Pending,
    deadline: Option<u64>,
}
#[derive(Default)]
pub(crate) struct CodexState {
    generation: u64,
    revision: u64,
    selected: BTreeMap<String, (String, Selection)>,
    dirty: BTreeSet<String>,
    pending: BTreeMap<String, Request>,
}
impl InputEngine {
    pub(crate) fn codex_deadline(&self)->Option<u64> {
        self.codex.pending.values().filter_map(|r|r.deadline).min()
    }
    pub(crate) fn expire_codex_requests(&mut self)->Result<Vec<Effect>,String> {
        let expired=self.codex.pending.iter().filter(|(_,r)|r.deadline.is_some_and(|d|d<=self.now_ms)).map(|(id,_)|id.clone()).collect::<Vec<_>>();
        let mut out=Vec::new();
        for id in expired {
            if let Some(request)=self.codex.pending.remove(&id) {
                out.extend(self.codex_result(request.operation,CodexResultV1::Error { code: "request_timed_out".into() })?);
            }
        }
        Ok(out)
    }

    pub(crate) fn has_codex_selection(&self, window: &str) -> bool {
        self.codex.selected.contains_key(window)
    }
    pub(crate) fn update_codex_lease(&mut self, window:&str, lease:&crate::generic::Lease) {
        if let Some((_, selected))=self.codex.selected.get_mut(window) {selected.lease=lease.clone();}
    }
    pub(crate) fn forget_codex(&mut self, window: &str) {
        self.codex.selected.remove(window);
        self.codex.dirty.remove(window);
        self.codex.pending.retain(|_, r| r.operation.selection().is_none_or(|s| s.lease.window != window));
    }
    pub(crate) fn refresh_codex(&mut self) -> Result<Vec<Effect>, String> {
        let selected = self.codex.selected.values().cloned().collect::<Vec<_>>();
        let mut effects = Vec::new();
        for (owner, mut selection) in selected {
            let Some(view) = self.generic.view(&selection.lease.window) else { continue };
            if !view.lease.same_context(&selection.lease) { continue }
            if self.codex.pending.values().any(|r| r.operation.selection().is_some_and(|s| s.lease.window == selection.lease.window)) {
                self.codex.dirty.insert(selection.lease.window.clone());
            } else {
                selection.lease = view.lease;
                effects.extend(self.resolve_codex(selection, owner)?);
            }
        }
        Ok(effects)
    }

    pub(crate) fn codex_request(
        &mut self,
        owner: String,
        command: CodexCommandV1,
        pending: Pending,
    ) -> Result<Effect, String> {
        self.codex_request_content(owner,command,pending).map(|e|Effect::Content(Box::new(e)))
    }
    pub(crate) fn codex_request_content(&mut self, owner:String, command:CodexCommandV1, pending:Pending) -> Result<polar_station_lgp::Effect,String> {
        if self.codex.pending.len() >= 256 {
            return Err("Too many pending Codex requests".into());
        }
        let id = polar_identity::generation::new_uuid_v7().to_string();
        let request = CodexRequestEnvelopeV1 {
            protocol_version: 1,
            api: CodexApiV1::CodexV1,
            request_id: id.clone(),
            owner_host_id: owner.clone(),
            command,
        };
        request.validate().map_err(|e| e.to_string())?;
        let frame = serde_json::to_value(LocalClientFrame::ApplicationRequest {
            request: ClientApplicationMessage::CodexV1(Box::new(request)),
        })
        .map_err(|e| e.to_string())?;
        let deadline=matches!(pending,Pending::Send(_)|Pending::RetryReceipt{..}).then_some(self.now_ms.saturating_add(30_000));
        self.codex.pending.insert(id, Request { owner, operation:pending, deadline });
        Ok(polar_station_lgp::Effect::Request { frame })
    }
    pub(crate) fn resolve_codex(
        &mut self,
        selection: Selection,
        owner: String,
    ) -> Result<Vec<Effect>, String> {
        // Revalidation of the same selected thread is not a target change.
        // Keep the confirmed destination until its authoritative reply changes it;
        // otherwise every activity notification invalidates in-flight Dictate.
        let existing = self.generic.view(&selection.lease.window).filter(|view| {
            view.lease.same_context(&selection.lease)
                && self.codex.selected.get(&selection.lease.window)
                    .is_some_and(|(current_owner, _)| current_owner == &owner)
        });
        let view = match existing {
            Some(view) => view,
            None => self.generic.observe(
                selection.lease.window.clone(),
                selection.lease.pane.clone(),
                selection.lease.draft_key.clone(),
                Destination::Unavailable("Resolving original Codex thread…".into()),
            )?,
        };
        let mut selection = selection;
        selection.lease = view.lease.clone();
        let mut observed=selection.clone(); observed.submit_after_resolve=None;
        self.codex.selected.insert(selection.lease.window.clone(), (owner.clone(), observed));
        Ok(vec![
            present(view),
            self.codex_request(
                owner,
                CodexCommandV1::GetSessionBindings {
                    target_id: selection.target.clone(),
                    session_id: selection.session.clone(),
                    managed_reference: selection.managed_reference.clone(),
                    thread_id: selection.original_agent_id.clone(),
                },
                Pending::Bindings(selection),
            )?,
        ])
    }
    pub(crate) fn codex_input(
        &mut self,
        input: &polar_station_lgp::Input,
    ) -> Result<Vec<Effect>, String> {
        use polar_station_lgp::Input;
        let response = match input {
            Input::Connected { generation, .. } => {
                self.codex.generation = *generation;
                self.codex.pending.clear();
                self.codex.dirty.clear();
                self.codex.revision = 0;
                // Refresh on the new transport; never replay a submission.
                let mut effects = self.refresh_codex()?;
                effects.extend(self.refresh_terminal_selections()?);
                return Ok(effects);
            }
            Input::Disconnected { generation } if *generation == self.codex.generation => {
                self.codex.pending.clear();
                let views = self.generic.invalidate_codex()?;
                for view in &views {
                    if let Some((_, selection)) = self.codex.selected.get_mut(&view.lease.window) {
                        selection.lease = view.lease.clone();
                    }
                }
                return Ok(views.into_iter().map(present).collect());
            }
            Input::RequestRejected {
                generation,
                request_id,
                ..
            } if *generation == self.codex.generation => {
                if let Some(request) = self.codex.pending.remove(request_id) {
                    return self.codex_result(
                        request.operation,
                        CodexResultV1::Error {
                            code: "request_not_admitted".into(),
                        },
                    );
                }
                return Ok(vec![]);
            }
            Input::Frame { generation, frame } if *generation == self.codex.generation => {
                match serde_json::from_value::<LocalHostFrame>(frame.clone()) {
                    Ok(LocalHostFrame::ApplicationResponse {
                        response: HostApplicationMessage::CodexV1(response),
                    }) => response,
                    Ok(LocalHostFrame::ApplicationStateChanged { api: polar_station_protocol::ApplicationStateApiV1::CodexV1, state_revision }) => {
                        if state_revision <= self.codex.revision { return Ok(vec![]) }
                        self.codex.revision = state_revision;
                        return self.refresh_codex();
                    }
                    _ => return Ok(vec![]),
                }
            }
            _ => return Ok(vec![]),
        };
        response.validate().map_err(|e| e.to_string())?;
        if self
            .codex
            .pending
            .get(&response.request_id)
            .is_none_or(|r| r.owner != response.owner_host_id)
        {
            return Ok(vec![]);
        }
        let request = self
            .codex
            .pending
            .remove(&response.request_id)
            .ok_or("Missing Codex request")?;
        if let CodexResultV1::Bindings { bindings } = &response.result {
            if bindings
                .iter()
                .any(|state| state.binding.owner_host_id != response.owner_host_id)
            {
                return self.codex_result(
                    request.operation,
                    CodexResultV1::Error {
                        code: "binding_owner_mismatch".into(),
                    },
                );
            }
        }
        self.codex_result(request.operation, response.result)
    }
    fn next_thread_lookup(&mut self, lookup: ThreadLookup) -> Result<Vec<Effect>, String> {
        let command = CodexCommandV1::GetThreadBinding {
            endpoint_id: lookup.endpoint.clone(),
            thread_id: lookup.selection.original_agent_id.clone().ok_or("Missing original Thread identity")?,
        };
        Ok(vec![self.codex_request(lookup.owner.clone(), command, Pending::Thread(Box::new(lookup)))?])
    }
    fn codex_result(
        &mut self,
        pending: Pending,
        result: CodexResultV1,
    ) -> Result<Vec<Effect>, String> {
        if let Some(selection) = pending.selection() {
            let Some(current) = self.generic.view(&selection.lease.window) else {
                return Ok(vec![]);
            };
            if !current.lease.same_context(&selection.lease) { return Ok(vec![]); }
            if self.codex.dirty.remove(&selection.lease.window) {
                if let Some((owner, _)) = self.codex.selected.get(&selection.lease.window).cloned() {
                    return self.resolve_codex(selection.clone(), owner);
                }
            }
        }
        match pending {
            Pending::Settings(selection) => {
                if let CodexResultV1::Settings { settings } = result {
                    let owner = self.codex.selected[&selection.lease.window].0.clone();
                    let endpoints = settings.endpoints.into_iter()
                        .filter(|e| settings.enabled && e.owner_host_id == owner && e.execution_target_id == selection.target)
                        .map(|e| e.id).collect::<BTreeSet<_>>();
                    let mut remaining = endpoints.into_iter().collect::<Vec<_>>();
                    if let Some(endpoint) = remaining.pop() {
                        return self.next_thread_lookup(ThreadLookup { selection, owner, endpoint, remaining, bindings: vec![] });
                    }
                }
                self.codex_result(Pending::Resolved(selection), CodexResultV1::Error { code: "no_persisted_route".into() })
            }
            Pending::Thread(mut lookup) => {
                match result {
                    CodexResultV1::Binding { binding } => {
                        if let Some(state) = binding {
                            if state.binding.owner_host_id != lookup.owner
                                || state.binding.endpoint_id != lookup.endpoint
                                || Some(state.binding.thread_id.as_str()) != lookup.selection.original_agent_id.as_deref() {
                                return self.codex_result(Pending::Resolved(lookup.selection), CodexResultV1::Error { code: "binding_identity_mismatch".into() });
                            }
                            lookup.bindings.push(state);
                        }
                    }
                    _ => return self.codex_result(Pending::Resolved(lookup.selection), CodexResultV1::Error { code: "binding_lookup_failed".into() }),
                }
                if let Some(endpoint) = lookup.remaining.pop() {
                    lookup.endpoint = endpoint;
                    return self.next_thread_lookup(*lookup);
                }
                self.codex_result(Pending::Resolved(lookup.selection), CodexResultV1::Bindings { bindings: lookup.bindings })
            }
            Pending::Bindings(selection) => {
                if let CodexResultV1::Bindings { bindings } = &result {
                    if selection.original_agent_id.is_some() && !bindings.iter().any(|state| binding_matches(&selection, state)) {
                        let owner = self.codex.selected[&selection.lease.window].0.clone();
                        return Ok(vec![self.codex_request(owner, CodexCommandV1::GetSettings, Pending::Settings(selection))?]);
                    }
                }
                self.codex_result(Pending::Resolved(selection), result)
            }
            Pending::Resolved(selection) => {
                let mut conversation_context = None;
                let destination = match result {
                    CodexResultV1::Bindings { bindings } => {
                        let mut matching = bindings.into_iter().filter(|s| binding_matches(&selection, s));
                        match (matching.next(), matching.next()) {
                            (Some(state), None) => {
                                let title = polar_station_session::thread_title(state.thread_name.as_deref(), state.metadata.preview.as_deref());
                                self.generic.describe_thread(&selection.lease.window, title.as_deref());
                                conversation_context = if self.reference_collection_enabled { recognition_context(state.metadata.preview.as_deref(), state.final_answer.as_deref()) } else { None };
                                self.generic.project(&selection.lease.window,state.metadata.cwd.as_ref().map(|cwd|format!("/@host/{}/@target/{}{}",state.binding.owner_host_id,selection.target,cwd)));
                                Destination::from(state.binding)
                            }
                            (None, _) => Destination::Unavailable("Original Codex thread is not bound".into()),
                            (Some(_), Some(_)) => Destination::Unavailable("Multiple original Codex bindings match this pane".into()),
                        }
                    }
                    _ => Destination::Unavailable("Unable to resolve original Codex thread".into()),
                };
                self.generic.conversation_context(&selection.lease.window, conversation_context);
                self.complete_input_resolution(selection,destination)
            }
            Pending::RetryReceipt { intent, owner, command } => {
                if !self.has_codex_submission(&intent) { return Ok(vec![]); }
                let unsubmitted = match &result {
                    CodexResultV1::Receipt { receipt: None } => true,
                    CodexResultV1::Receipt { receipt: Some(receipt) } => {
                        if receipt.intent_id != intent {
                            return Err("Codex receipt identity mismatch".into());
                        }
                        receipt.status == CodexSubmissionStatusV1::Received
                    }
                    _ => false,
                };
                if !unsubmitted {
                    return self.codex_result(Pending::Send(intent), result);
                }
                // Explicit Retry only: reuse the saved payload and intent. Host
                // admission/ledger deduplication handles races with the first send.
                let request = match self.codex_request(owner, *command, Pending::Send(intent.clone())) {
                    Ok(request)=>request,
                    Err(code)=>return self.codex_result(Pending::Send(intent),CodexResultV1::Error { code }),
                };
                self.generic.watch_pending(&intent, self.now_ms);
                let mut out = vec![request];
                out.extend(self.generic.active_views().into_iter().map(present));
                Ok(out)
            }
            Pending::Send(intent) => {
                if !self.has_codex_submission(&intent) {return Ok(vec![]);}
                if self.content.idea_submission(&intent).is_some() {
                    // A rejected receipt query says nothing about an earlier
                    // send. Only a failed save/construction or Host receipt can
                    // release the immutable domain intent.
                    let effects=self.content.complete_idea_submission(&intent,result,false)?;
                    let out=self.content_submission_effects(effects)?
                        .into_iter().map(|e|Effect::Content(Box::new(e))).collect();
                    return Ok(out);
                }
                if let CodexResultV1::Receipt {
                    receipt: Some(receipt),
                } = result
                {
                    if receipt.intent_id != intent {
                        return Err("Codex receipt identity mismatch".into());
                    }
                    match receipt.status {
                        CodexSubmissionStatusV1::Accepted => {
                            self.generic.resolve(&intent, receipt.clear_input)?
                        }
                        CodexSubmissionStatusV1::Rejected => {
                            self.generic.reject(&intent,format!("Send failed: {}. Use Send history to recover it.",receipt.error_code.as_deref().unwrap_or(&receipt.label)))?
                        }
                        _ => self.generic.submission_error(&intent,"Host has not confirmed the original send; Retry checks its status before continuing".into()),
                    }
                } else {
                    self.generic.submission_error(&intent,"Host has not confirmed the original send; Retry checks its status before continuing".into());
                }
                // Ambiguous/error outcomes retain the immutable intent for receipt lookup.
                let mut out = self
                    .generic
                    .active_views()
                    .into_iter()
                    .map(present)
                    .collect::<Vec<_>>();
                self.append_input_snapshot(&mut out);
                Ok(out)
            }
        }
    }
}

fn binding_matches(selection: &Selection, state: &CodexStateV1) -> bool {
    // A Thread can be presented in multiple terminals over its lifetime. Its
    // optional terminal association does not change the original send target.
    if let Some(thread) = selection.original_agent_id.as_deref() {
        return thread == state.binding.thread_id;
    }
    state.binding.session.as_ref().is_some_and(
        |key| key.execution_target.as_str() == selection.target
            && (key.tmux_session_id == selection.session
                || selection.managed_reference.as_deref() == Some(key.tmux_session_id.as_str())),
    )
}

/// Only already-observed text from the selected original thread; no history IO,
/// tool output, system prompt or additional conversation store.
pub(crate) fn recognition_context(preview: Option<&str>, final_answer: Option<&str>) -> Option<String> {
    let bounded =
        |text: &str, max: usize| text[..text.floor_char_boundary(max.min(text.len()))].to_owned();
    let preview = bounded(preview.unwrap_or_default(), 2048);
    let answer = bounded(final_answer.unwrap_or_default(), 6000);
    if preview.trim().is_empty() && answer.trim().is_empty() {
        return None;
    }
    Some(format!(
        "Thread preview:\n{preview}\n\nMost recent final answer:\n{answer}"
    ))
}


