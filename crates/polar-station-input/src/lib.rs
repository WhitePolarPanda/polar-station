//! Shared Station input use cases. Content behavior stays in its existing owner.
//!
//! All native input actions, projections and durable submission coordination
//! enter here. Specialized domains retain their existing document ownership.
use polar_station_lgp::{Effect, Engine, Input};
pub mod actions;
pub mod bottom_bar;
mod codex;
pub mod generic;
pub mod input;
pub mod presentation;
mod submission;
pub use polar_transcreation::learning;
pub mod terminal;

/// Application-scoped owner. Native windows borrow the same instance.
#[derive(Default)]
pub struct InputEngine {
    content: Engine,
    terminal: terminal::TerminalState,
    codex: codex::CodexState,
    submissions: submission::SubmissionCoordinator,
    snapshot_revision: u64,
    now_ms:u64,
    reference_collection_enabled:bool,
    learning_inflight:std::collections::BTreeSet<String>,
    content_windows: std::collections::BTreeMap<String, String>,
    pub generic: generic::GenericDrafts,
    browsers:bottom_bar::Browsers,
}

impl InputEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance_clock(&mut self, now_ms:u64) { self.now_ms=self.now_ms.max(now_ms); self.content.advance_clock(self.now_ms); }
    pub fn next_deadline_ms(&self)->Option<u64> { self.content.next_deadline_ms().into_iter().chain(self.generic.next_deadline_ms()).chain(self.codex_deadline()).min() }

    /// Shared native entrypoint; old content commands retain their wire shape.
    pub fn dispatch(&mut self, input: input::Input) -> Result<Vec<input::Effect>, String> {
        if let input::Input::Content(polar_station_lgp::Input::Tick{now_ms})=&input {self.advance_clock(*now_ms);}
        self.generic.now_ms=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0,|v|v.as_millis().min(u128::from(u64::MAX)) as u64);
        let mut effects=self.expire_codex_requests()?;
        let expired=self.generic.expire_pending(self.now_ms);
        effects.extend(self.dispatch_inner(input)?);
        if expired { effects.extend(self.generic.active_views().into_iter().map(terminal::present)); }
        for sample in self.generic.learning_samples() {
            if self.learning_inflight.insert(sample.intent.clone()) {effects.push(input::Effect::Generic(input::GenericEffect::LearnRefine{sample}));}
        }
        Ok(effects)
    }
    fn dispatch_inner(&mut self,input:input::Input)->Result<Vec<input::Effect>,String> {
        use input::{Effect, GenericEffect, GenericInput, Input};
        match input {
            Input::Content(value) => {
                let mut out = self.codex_input(&value)?;
                out.extend(
                    self.dispatch_content(value)?
                        .into_iter()
                        .map(|effect| Effect::Content(Box::new(effect))),
                );
                Ok(out)
            }
            Input::Generic(value) => {
                let view = match value {
                    GenericInput::InputAction { window_id, pane_id, action } => return self.active_action(window_id, pane_id, action),
                    GenericInput::ReferenceCollection { enabled } => {
                        if self.reference_collection_enabled == enabled { return Ok(vec![]); }
                        self.reference_collection_enabled = enabled;
                        if enabled { return self.refresh_codex(); }
                        self.generic.clear_conversation_contexts();
                        return Ok(self.generic.active_views().into_iter().map(terminal::present).collect());
                    }
                    GenericInput::DictatedInput { lease,source,text } => {
                        let view=self.generic.record_refinement(&lease,source,text)?;
                        let mut out=vec![terminal::present(view)];self.append_input_snapshot(&mut out);return Ok(out);
                    }
                    GenericInput::RefinedInput { lease,original,text,english } => {
                        let view=self.generic.refined(&lease,original,text,english)?;
                        let mut out=vec![terminal::present(view)];self.append_input_snapshot(&mut out);return Ok(out);
                    }
                    GenericInput::LearningStored { intent,success } => {
                        // A failed admission is retried on restored draft state; never spin.
                        if success {self.generic.learned(&intent);self.learning_inflight.remove(&intent);}
                        let mut out=Vec::new();self.append_input_snapshot(&mut out);return Ok(out);
                    }

                    GenericInput::SelectTerminal {
                        window_id,
                        pane_id,
                        target_id,
                        session_id,
                    } => return self.select_terminal(window_id, pane_id, target_id, session_id),
                    GenericInput::SeedFile {
                        window_id,
                        pane_id,
                        lease,
                    } => {
                        if let Some(source) = self
                            .generic
                            .view(&window_id)
                            .filter(|v| v.lease.same_context(&lease))
                        {
                            self.browsers.seed(pane_id, source.bar);
                        }
                        return Ok(Vec::new());
                    }
                    GenericInput::FilePaths { draft_key, paths } => {
                        self.generic.append_paths(&draft_key, paths)?;
                        let mut out = self
                            .generic
                            .active_views()
                            .into_iter()
                            .filter(|v| v.lease.draft_key == draft_key)
                            .map(terminal::present)
                            .collect();
                        self.append_input_snapshot(&mut out);
                        return Ok(out);
                    }
                    GenericInput::SubmitFile { lease, route } => {
                        return self.submit_bound(lease, true, Some(*route));
                    }
                    GenericInput::SelectFile {
                        window_id,
                        pane_id,
                        mode,
                        host,
                        recipient,
                        title,
                        target,
                        origin,
                    } => {
                        let (key, mut bar) = self.browsers.select(
                            &pane_id,
                            mode,
                            target.unwrap_or_else(|| host.clone()),
                            recipient,
                            title,
                        )?;
                        bar.file_actions(&host, origin.as_deref());
                        self.leave_terminal(&window_id);
                        let effects=self.content.dispatch(polar_station_lgp::Input::Deselect {window_id:window_id.clone()})?;
                        self.generic.observe(window_id.clone(),pane_id,key,generic::Destination::NonInput)?;
                        self.generic.set_bar(&window_id,bar);
                        let mut output=effects.into_iter().map(|effect|Effect::Content(Box::new(effect))).collect::<Vec<_>>();
                        output.push(terminal::present(self.generic.view(&window_id).ok_or("File input context missing")?));
                        return Ok(output);
                    }
                    GenericInput::SelectNonInput {window_id,pane_id,file_origin} => {
                        self.leave_terminal(&window_id);
                        let effects=self.content.dispatch(polar_station_lgp::Input::Deselect {window_id:window_id.clone()})?;
                        let key = match file_origin {
                            Some(origin) if origin.len() == 64 && origin.bytes().all(|b|b.is_ascii_hexdigit()) =>
                                format!("history:{origin}:{pane_id}"),
                            Some(_) => return Err("Invalid History draft target".into()),
                            None => format!("non-input:{pane_id}"),
                        };
                        let view=self.generic.observe(window_id,pane_id,key,generic::Destination::NonInput)?;
                        let mut output=effects.into_iter().map(|effect|Effect::Content(Box::new(effect))).collect::<Vec<_>>();
                        output.push(terminal::present(view));
                        return Ok(output);
                    }
                    GenericInput::SessionCompleted {
                        request_id,
                        value,
                        error,
                    } => return self.session_completed(request_id, value, error),
                    GenericInput::QuoteSelection { lease, text } => {
                        self.generic.pending_submission(&lease)?; // exact live context and draft revision
                        if !self.generic.view(&lease.window).is_some_and(|v| v.bar.quote) {
                            return Err("This Pane does not accept terminal selections".into());
                        }
                        if text.is_empty() || text.len() > 1024 * 1024 {
                            return Err("Invalid terminal selection".into());
                        }
                        return Ok(vec![Effect::Generic(GenericEffect::InsertText {
                            lease,
                            text,
                        })]);
                    }
                    GenericInput::RefreshInput { lease } => return self.refresh_input(lease),
                    GenericInput::SubmitInput { lease, press_enter } => {
                        return self.submit_terminal(lease, press_enter)
                    }
                    GenericInput::SnapshotStored { revision, success } => {
                        return self.snapshot_stored(revision, success)
                    }
                    GenericInput::ObserveInput {
                        window_id,
                        pane_id,
                        draft_key,
                        destination,
                    } => self
                        .generic
                        .observe(window_id, pane_id, draft_key, destination)?,
                    GenericInput::EditInput { lease, text } => self.generic.edit(&lease, text)?,
                    GenericInput::RecoverSend { lease, intent } => {
                        if self.generic.pending_submission(&lease)?.is_some_and(|(pending, _)| pending == intent) {
                            return self.refresh_input(lease);
                        }
                        if let Some(text) = self.generic.recover_send(&lease, &intent)? {
                            return Ok(vec![Effect::Generic(GenericEffect::CopySendText { window_id: lease.window, text })]);
                        }
                        let mut out = self.generic.view(&lease.window).into_iter().map(terminal::present).collect();
                        self.append_input_snapshot(&mut out);
                        return Ok(out);
                    }
                };
                Ok(vec![Effect::Generic(GenericEffect::InputBar { view:Box::new(view) })])
            }
        }
    }

    /// Compatibility boundary for existing Chat, Idea and Inquiry adapters.
    /// No second content engine, draft copy or request queue is created.
    pub fn dispatch_content(&mut self, input: Input) -> Result<Vec<Effect>, String> {
        let effects = self.dispatch_content_domain(input)?;
        self.content_submission_effects(effects)
    }
    fn dispatch_content_domain(&mut self, input: Input) -> Result<Vec<Effect>, String> {
        match input {
            Input::ExportDrafts => {
                self.snapshot_revision = self
                    .snapshot_revision
                    .checked_add(1)
                    .ok_or("Snapshot revision exhausted")?;
                let mut effects = self.content.dispatch(Input::ExportDrafts)?;
                for effect in &mut effects {
                    if let Effect::Drafts { value } = effect {
                        let mut snapshot = serde_json::json!({"schema":"polar.station.input.v1", "snapshot_revision":self.snapshot_revision, "content_drafts":value, "generic_drafts":self.generic.snapshot()?});
                        while serde_json::to_vec(&snapshot).map_err(|e| e.to_string())?.len() > 1024 * 1024 {
                            if self.generic.trim_send_history() {
                                snapshot["generic_drafts"] = self.generic.snapshot()?;
                            } else if self.content.trim_send_history() {
                                if let Some(polar_station_lgp::Effect::Drafts { value }) = self.content.dispatch(Input::ExportDrafts)?.pop() {
                                    snapshot["content_drafts"] = value;
                                }
                            } else {
                                return Err("Combined input drafts exceed storage budget".into());
                            }
                        }
                        *value = snapshot;
                    }
                }
                Ok(effects)
            }
            Input::RestoreDrafts { drafts } if drafts["schema"] == "polar.station.input.v1" => {
                let mut generic = generic::GenericDrafts::default();
                generic.restore_drafts(drafts["generic_drafts"].clone())?;
                // Validate all domains before replacing the live content owner.
                let mut content = Engine::new();
                content.dispatch(Input::RestoreDrafts {
                    drafts: drafts["content_drafts"].clone(),
                })?;
                let effects = self.content.dispatch(Input::RestoreDrafts {
                    drafts: drafts["content_drafts"].clone(),
                })?;
                self.generic = generic;
                self.submissions.saving.clear();
                Ok(effects)
            }
            Input::Close { pane_id } => {
                self.browsers.close(&pane_id);
                let mut effects = Vec::new();
                for view in self.generic.active_views() {
                    if view.bar.is_file() && view.lease.pane == pane_id {
                        let window_id = view.lease.window;
                        self.leave_terminal(&window_id);
                        effects.push(Effect::ComposerClosed { window_id });
                    }
                }
                effects.extend(self.content.dispatch(Input::Close { pane_id })?);
                Ok(effects)
            }
            // An empty Tab has no input target. Release the live lease but
            // keep the Pane draft and other content bindings in this window.
            Input::Deselect { window_id } if self.generic.view(&window_id).is_some() => {
                self.leave_terminal(&window_id);
                Ok(vec![Effect::ComposerClosed { window_id }])
            }
            Input::WindowClosed { window_id } => {
                self.leave_terminal(&window_id);
                self.content_windows
                    .retain(|_, window| window != &window_id);
                self.content.dispatch(Input::WindowClosed { window_id })
            }
            value => {
                let opened = match &value {
                    Input::Open {
                        pane_id, window_id, ..
                    }
                    | Input::OpenIdea {
                        pane_id, window_id, ..
                    } => Some((pane_id.clone(), window_id.clone())),
                    _ => None,
                };
                let selected = if let Input::SelectionChanged { pane_id } = &value {
                    self.content_windows.get(pane_id).cloned()
                } else {
                    None
                };
                let effects = self.content.dispatch(value)?;
                if let Some((pane, window)) = opened {
                    self.content_windows.insert(pane, window);
                }
                if let Some(window) = selected {
                    self.leave_terminal(&window);
                }
                Ok(effects)
            }
        }
    }
}
