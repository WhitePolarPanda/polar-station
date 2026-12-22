//! Terminal selection and submission use cases; execution remains in the Host adapter.
use crate::{
    generic::{Destination, Lease, Submission},
    input::{Effect, GenericEffect},
    InputEngine,
};
use polar_station_session::{DeliveryStatus, InputJob, InputRequest, InputResolution, Receipt, ResolveInput};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct Selection {
    pub(crate) lease: Lease,
    pub(crate) target: String,
    pub(crate) session: String,
    pub(crate) managed_reference: Option<String>,
    pub(crate) original_agent_id: Option<String>,
    pub(crate) submit_after_resolve: Option<(u64,bool)>,
}
enum Pending {
    Selection(Selection),
    Send {
        intent: String,
        reference: polar_station_session::SessionReference,
    },
}
#[derive(Default)]
pub(crate) struct TerminalState {
    selected: BTreeMap<String, Selection>,
    pending: BTreeMap<String, Pending>,
}
fn id() -> String {
    polar_identity::generation::new_uuid_v7().to_string()
}
pub(crate) fn present(view: crate::generic::GenericView) -> Effect {
    Effect::Generic(GenericEffect::InputBar { view:Box::new(view) })
}
fn request(job: InputJob) -> Effect {
    Effect::Generic(GenericEffect::SessionRequest {
        request: Box::new(job),
    })
}

impl InputEngine {
    pub(crate) fn refresh_terminal_selections(&mut self) -> Result<Vec<Effect>, String> {
        let leases = self.terminal.selected.keys()
            .filter(|window| !self.has_codex_selection(window))
            .filter_map(|window| self.generic.view(window).map(|view| view.lease))
            .collect::<Vec<_>>();
        let mut effects = Vec::new();
        for lease in leases {
            effects.extend(self.refresh_input(lease)?);
        }
        Ok(effects)
    }

    pub(crate) fn leave_terminal(&mut self, window: &str) {
        self.forget_codex(window);
        self.generic.close_window(window);
        self.terminal.selected.remove(window);
        self.terminal.pending.retain(|_,pending|!matches!(pending,Pending::Selection(selection) if selection.lease.window==window));
    }

    pub(crate) fn select_terminal(
        &mut self,
        window: String,
        pane: String,
        target: String,
        session: String,
    ) -> Result<Vec<Effect>, String> {
        for value in [&target, &session] {
            polar_station_protocol::validate_stable_identifier(value, "terminal target")
                .map_err(|e| e.to_string())?;
        }
        if let Some(current) = self.terminal.selected.get(&window) {
            if current.lease.pane == pane && current.target == target && current.session == session
            {
                if let Some(view) = self.generic.view(&window) {
                    return Ok(vec![present(view)]);
                }
            }
        }
        self.forget_codex(&window);
        let key = serde_json::to_string(&(&pane, &target, &session)).map_err(|e| e.to_string())?;
        let mut view = self.generic.observe(
            window.clone(),
            pane,
            key,
            Destination::Unavailable("Resolving terminal input…".into()),
        )?;
        view.bar = crate::bottom_bar::Bar::terminal(&target, None, None, false);
        self.generic.set_bar(&window, view.bar.clone());
        let selection = Selection {
            lease: view.lease.clone(),
            target: target.clone(),
            session: session.clone(),
            managed_reference: None,
            original_agent_id: None,
            submit_after_resolve: None,
        };
        self.terminal.pending.retain(
            |_, pending| !matches!(pending,Pending::Selection(old) if old.lease.window==window),
        );
        self.terminal
            .selected
            .insert(window.clone(), selection.clone());
        let request_id = id();
        self.terminal
            .pending
            .insert(request_id.clone(), Pending::Selection(selection));
        let mut out = self
            .content
            .dispatch(polar_station_lgp::Input::Deselect { window_id: window })?
            .into_iter()
            .map(|e| Effect::Content(Box::new(e)))
            .collect::<Vec<_>>();
        out.push(present(view));
        out.push(request(InputJob {
            request_id,

            request: InputRequest::ResolveInput {
                input: ResolveInput { target_id: target, session_id: session, pane_id: None },
            },
        }));
        Ok(out)
    }

    pub(crate) fn session_completed(
        &mut self,
        request_id: String,
        value: Option<serde_json::Value>,
        error: Option<String>,
    ) -> Result<Vec<Effect>, String> {
        let Some(pending) = self.terminal.pending.remove(&request_id) else {
            return Ok(vec![]);
        };
        match pending {
            Pending::Selection(selection) => {
                let Some(current) = self.generic.view(&selection.lease.window) else {
                    return Ok(vec![]);
                };
                if !current.lease.same_context(&selection.lease) {
                    return Ok(vec![]);
                }
                let destination = if let Some(error) = error {
                    Destination::Unavailable(error)
                } else {
                    let result: InputResolution =
                        serde_json::from_value(value.ok_or("Missing Session resolution")?)
                            .map_err(|e| e.to_string())?;
                    if !result.matches_selection(&selection.target, &selection.session, None) {
                        return self.complete_input_resolution(selection, Destination::Unavailable("Original Session changed".into()));
                    }
                    match result {
                        InputResolution::Codex { source, agent, .. } => {
                            let window = &selection.lease.window;
                            self.generic.describe_codex(window, &selection.target, agent.as_ref().map(|a| a.title.as_str()));
                            if let Some(dir)=agent.as_ref().and_then(|a|a.project_directory.as_deref()) {
                                self.generic.set_bar(window,crate::bottom_bar::Bar::terminal(&selection.target,Some(dir),None,true));
                            }
                            self.generic.project(window, agent.as_ref().and_then(|a| a.project_directory.as_ref())
                                .map(|cwd| format!("/@host/{}/@target/{}{}", source.owner, selection.target, cwd)));
                            let context = if self.reference_collection_enabled {
                                crate::codex::recognition_context(agent.as_ref().and_then(|a| a.preview.as_deref()), None)
                            } else { None };
                            self.generic.conversation_context(window, context);
                            Destination::Codex(*source)
                        }
                        InputResolution::Ready(selected) => {
                            let session = &selected.session;
                            self.generic.describe_session(&selection.lease.window, session);
                            if session.kind == "codex_plane" {
                                let mut selection = selection;
                                selection.session = session.session_id.clone();
                                selection.managed_reference = session.managed_reference.clone();
                                selection.original_agent_id = session.original_agent_id.clone();
                                return self.resolve_codex(selection, selected.source_host_id);
                            }
                            match session.input_pane() {
                                Some(pane) => Destination::Terminal(pane.reference.clone()),
                                None => Destination::Unavailable("No active terminal input endpoint".into()),
                            }
                        }
                        InputResolution::Pending => Destination::Unavailable("Terminal observation pending".into()),
                        InputResolution::Conflict => Destination::Unavailable("Original Session reference is ambiguous".into()),
                        InputResolution::Unauthorized => Destination::Unavailable("Terminal access denied".into()),
                        InputResolution::Gone => Destination::Unavailable("Original Session is unavailable".into()),
                    }
                };
                self.complete_input_resolution(selection,destination)
            }
            Pending::Send { intent, reference } => {
                if !self.generic.has_pending(&intent) {return Ok(vec![]);}
                let mut refresh = Vec::new();
                if error.is_none() {
                    let receipt: Receipt =
                        serde_json::from_value(value.ok_or("Missing Session receipt")?)
                            .map_err(|e| e.to_string())?;
                    if receipt.intent_id != intent || receipt.reference != reference {
                        return Err("Session receipt identity mismatch".into());
                    }
                    // This owner dispatches each frozen intent once, including across
                    // snapshot restore. Unlike the general Session API, it cannot have
                    // an earlier write followed by a replay rejected after cache eviction.
                    let rejected_once = receipt.state == DeliveryStatus::DeliveryUnknown
                        && receipt.error.as_deref() == Some("input_reference_changed_no_retry");
                    use polar_station_session::SubmissionDisposition;
                    let disposition = SubmissionDisposition::from(receipt.state);
                    if rejected_once || disposition != SubmissionDisposition::Unconfirmed {
                        // Match before clearing the immutable pending intent. A receipt for
                        // an old Pane must not refresh a newly selected Pane/window.
                        refresh = self.terminal.selected.keys().filter_map(|window| {
                            let view = self.generic.view(window)?;
                            let (pending, _) = self.generic.pending_submission(&view.lease).ok()??;
                            (pending == intent).then_some(view.lease)
                        }).collect();
                    }
                    match disposition {
                        SubmissionDisposition::Confirmed => self.generic.resolve(&intent, true)?,
                        SubmissionDisposition::Rejected => {
                            self.generic.reject(&intent,format!("Send failed before write: {}. Use Send history to recover it.",receipt.error.as_deref().unwrap_or("target rejected input")))?
                        }
                        _ if rejected_once => self.generic.reject(&intent,"Input target changed before write. Use Send history to recover the text.".into())?,
                        _ => self.generic.submission_error(&intent, receipt.error.unwrap_or_else(|| "Receipt unavailable".into())),
                    }
                } else if let Some(error) = error {
                    self.generic.submission_error(&intent, error);
                }
                let mut out = self
                    .generic
                    .active_views()
                    .into_iter()
                    .map(present)
                    .collect::<Vec<_>>();
                for lease in refresh {
                    if let Some(view) = self.generic.view(&lease.window) {
                        out.extend(self.refresh_input(view.lease)?);
                    }
                }
                self.append_input_snapshot(&mut out);
                Ok(out)
            }
        }
    }

    pub(crate) fn refresh_input(&mut self, lease: Lease) -> Result<Vec<Effect>, String> {
        let pending = self.generic.pending_submission(&lease)?;
        if let Some((intent, submission)) = pending {
            return match submission {
                Submission::Terminal(send) => {
                    let request_id = id();
                    self.terminal.pending.insert(
                        request_id.clone(),
                        Pending::Send {
                            intent: intent.clone(),
                            reference: send.reference.clone(),
                        },
                    );
                    Ok(vec![request(InputJob {
                        request_id,

                        request: InputRequest::Receipt {
                            principal: "station-input".into(),
                            input: polar_station_session::ReceiptRequest {
                                intent_id: intent,
                                reference: send.reference,
                            },
                        },
                    })])
                }
                Submission::Codex { owner_host_id, .. } => Ok(vec![self.codex_request(
                    owner_host_id,
                    polar_station_protocol::CodexCommandV1::GetReceipt {
                        intent_id: intent.clone(),
                    },
                    crate::codex::Pending::Send(intent),
                )?]),
            };
        }
        let selection = self
            .terminal
            .selected
            .get(&lease.window)
            .ok_or("Input selection missing")?
            .clone();
        self.terminal.selected.remove(&lease.window);
        self.select_terminal(
            lease.window,
            lease.pane,
            selection.target,
            selection.session,
        )
    }

    pub(crate) fn append_input_snapshot(&mut self,out:&mut Vec<Effect>) {
        match self.dispatch_content(polar_station_lgp::Input::ExportDrafts) {
            Ok(effects)=>out.extend(effects.into_iter().map(|e|Effect::Content(Box::new(e)))),
            Err(error)=>out.push(Effect::Content(Box::new(polar_station_lgp::Effect::Error{message:format!("Could not save updated send state: {error}. Keep a copy of your draft before closing.")}))),
        }
    }

    pub(crate) fn complete_input_resolution(&mut self, selection:Selection, destination:Destination) -> Result<Vec<Effect>,String> {
        let error=if let Destination::Unavailable(reason)=&destination {Some(reason.clone())} else {None};
        let view=self.generic.observe(selection.lease.window.clone(),selection.lease.pane.clone(),selection.lease.draft_key.clone(),destination)?;
        self.update_codex_lease(&selection.lease.window,&view.lease);
        if let Some((revision,press_enter))=selection.submit_after_resolve {
            let error=if view.lease.draft_revision!=revision {Some("Draft changed while resolving the target; draft retained. Send again.".into())} else {error};
            if let Some(message)=error {
                return Ok(vec![present(view),Effect::Content(Box::new(polar_station_lgp::Effect::Error{message}))]);
            }
            return match self.submit_terminal(view.lease.clone(),press_enter) {
                Ok(effects)=>Ok(effects),
                Err(message)=>Ok(vec![present(self.generic.view(&view.lease.window).unwrap_or(view)),Effect::Content(Box::new(polar_station_lgp::Effect::Error{message}))]),
            };
        }
        Ok(vec![present(view)])
    }

    pub(crate) fn submit_terminal(
        &mut self,
        lease: Lease,
        press_enter: bool,
    ) -> Result<Vec<Effect>, String> {
        self.submit_bound(lease, press_enter, None)
    }

    pub(crate) fn submit_bound(
        &mut self,
        lease: Lease,
        press_enter: bool,
        route: Option<polar_station_protocol::FileRoute>,
    ) -> Result<Vec<Effect>, String> {
        if let Some((intent, submission)) = self.generic.pending_submission(&lease)? {
            if let Submission::Codex { owner_host_id, command } = submission {
                let request = self.codex_request(
                    owner_host_id.clone(),
                    polar_station_protocol::CodexCommandV1::GetReceipt { intent_id: intent.clone() },
                    crate::codex::Pending::RetryReceipt {
                        intent: intent.clone(), owner: owner_host_id, command: Box::new(command),
                    },
                )?;
                self.generic.watch_pending(&intent, self.now_ms);
                let mut out = vec![request];
                out.extend(self.generic.active_views().into_iter().map(present));
                return Ok(out);
            }
            return self.refresh_input(lease);
        }
        if self.generic.needs_resolution(&lease)? {
            let out=self.refresh_input(lease.clone())?;
            for pending in self.terminal.pending.values_mut() {
                if let Pending::Selection(selection)=pending {
                    if selection.lease.window==lease.window && selection.lease.pane==lease.pane {
                        selection.submit_after_resolve=Some((lease.draft_revision,press_enter));
                    }
                }
            }
            return Ok(out);
        }
        let intent = id();
        if let Some(route) = route {
            self.generic.stage_file(&lease, intent.clone(), route)?;
        } else {
            if !self
                .terminal
                .selected
                .get(&lease.window)
                .is_some_and(|selection| selection.lease.pane == lease.pane)
            {
                return Err("Terminal selection changed".into());
            }
            self.generic.stage(&lease, intent.clone(), press_enter)?;
        }
        self.generic.watch_pending(&intent,self.now_ms);
        let effects = match self.stage_submission_snapshot(intent.clone()) {
            Ok(effects) => effects,
            Err(error) => {
                self.generic.resolve(&intent, false)?;
                return Err(error);
            }
        };
        let mut out = effects
            .into_iter()
            .map(|e| Effect::Content(Box::new(e)))
            .collect::<Vec<_>>();
        if let Some(view) = self.generic.view(&lease.window) {
            out.push(present(view));
        }
        Ok(out)
    }

    pub(crate) fn dispatch_saved_terminal(&mut self, intent:String, input:polar_station_session::SendRequest) -> Effect {
        let request_id=id();
        self.terminal.pending.insert(request_id.clone(),Pending::Send { intent,reference:input.reference.clone() });
        request(InputJob { request_id,request:InputRequest::Send { principal:"station-input".into(),input } })
    }
}
