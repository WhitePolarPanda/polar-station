//! Compose existing observations and tool preparation for both native pages.
//! The desktop client still owns transport correlation, cancellation and deadlines.
use super::diagnostics::*;
use super::tool_preparation::{PreparationOutcome, ToolPreparation};
use crate::dictate::Phase;
use polar_station_protocol::{MachineConnectionV1, SessionEditorRequestV1, SessionEditorResultV1};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiagnosticsInput {
    RetrySetup { token: u64 },
    Facts {
        generation: u64,
        facts: Box<DiagnosticsFacts>,
    },
    Refresh,
    RefreshTarget { target: String },
    DictateTrialSucceeded,
    DictateTrialProgress { phase: Phase, error: Option<String>, retry_id: Option<String> },
    Action {
        action: DiagnosticAction,
    },
    Returned,
    SetupStarted {token:u64,error:Option<String>},
    SetupExited {token:u64,exit_code:Option<u32>},
    Complete {
        token: u64,
        result: Option<Box<SessionEditorResultV1>>,
        error: Option<String>,
    },
}
#[derive(Debug, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiagnosticsEffect {
    SetupResult { token: u64, status: super::tool_preparation::SetupStatus },
    LaunchSetup {replace_setup_id:Option<String>,token:u64,setup:polar_station_protocol::ToolSetupLaunchV1},
    FocusSetup {token:u64,setup_id:String},
    Read {
        token: u64,
        request: SessionEditorRequestV1,
    },
    Present {
        action: DiagnosticAction,
    },

}
#[derive(Debug, Serialize)]
pub struct DiagnosticsOutput {
    pub projection: DiagnosticsProjection,
    pub busy: bool,
    pub message: Option<String>,
    pub effects: Vec<DiagnosticsEffect>,
}
struct ActiveSetup {
    preparation: ToolPreparation,
    row_id: String,
}

#[derive(Default)]
pub struct DiagnosticsEngine {
    facts: DiagnosticsFacts,
    generation: u64,
    next_token: u64,
    reads: BTreeMap<u64, String>,
    preparations: BTreeMap<String, ActiveSetup>,
    message: Option<String>,
    trial_retry_id: Option<String>,
    dictate_trial: Option<(Phase, Option<String>)>,
}
impl DiagnosticsEngine {
    fn token(&mut self) -> u64 {
        self.next_token = self
            .next_token
            .checked_add(1)
            .expect("diagnostics token exhausted");
        self.next_token
    }
    fn target_available(&self, target: &str) -> bool {
        Self::target_available_in(&self.facts, target)
    }
    fn target_available_in(facts: &DiagnosticsFacts, target: &str) -> bool {
        facts.host == DiagnosticHostConnection::Connected
            && (target == "local"
                || facts.connections.as_ref().is_some_and(|connections| {
                    connections
                        .machines
                        .iter()
                        .any(|machine| machine.id == target)
                        && connections.machine_statuses.iter().any(|status| {
                            status.id == target
                                && status.connection.status
                                    == polar_station_protocol::ControlConnectionStatusV1::Connected
                        })
                }))
    }
    fn machine<'a>(facts: &'a DiagnosticsFacts, id: &str) -> Option<&'a MachineConnectionV1> {
        facts.connections.as_ref()?.machines.iter().find(|machine| machine.id == id)
    }
    fn begin_preparation(
        &mut self,
        target: String,
        row_id: String,
        request: SessionEditorRequestV1,
    ) -> Vec<DiagnosticsEffect> {
        if self.preparations.get(&target).is_some_and(|a|a.preparation.is_pending() || a.preparation.checking()) {
            return vec![];
        }
        let token = self.token();
        self.message = None;
        let mut preparation = self.preparations.remove(&target).filter(|a|a.row_id==row_id)
            .map(|a|a.preparation).unwrap_or_default();
        preparation.start_tools(token, target.clone(), &request);
        self.preparations.insert(target, ActiveSetup {
            preparation,
            row_id,
        });
        vec![DiagnosticsEffect::Read { token, request }]
    }

    fn update_preparation(
        &mut self,
        token: u64,
        update: impl FnOnce(&mut ToolPreparation, &str) -> PreparationOutcome,
    ) -> Option<Vec<DiagnosticsEffect>> {
        let (target, active) = self.preparations.iter_mut()
            .find(|(_, active)| active.preparation.token() == Some(token))?;
        let preparation = &mut active.preparation;
        // Facts removes attempts for a changed or unavailable target before
        // accepting later events from its former connection.
        let outcome = update(preparation, target);
        if preparation.is_pending() {
            return Some(self.preparation_outcome(None, outcome));
        }
        let target = target.clone();
        Some(self.preparation_outcome(Some(target), outcome))
    }
    fn inspect(&mut self, target: String) -> Vec<DiagnosticsEffect> {
        if self.facts.inspection_supported != Some(true)
            || !self.target_available(&target)
            || self.reads.values().any(|current| *current == target)
        {
            return vec![];
        }
        let token = self.token();
        self.reads.insert(token, target.clone());
        vec![DiagnosticsEffect::Read {
            token,
            request: SessionEditorRequestV1::InspectTools {
                execution_target_id: target,
            },
        }]
    }
    fn refresh(&mut self) -> Vec<DiagnosticsEffect> {
        if let Some(targets) = self.facts.inspection_targets.clone() {
            return targets.into_iter().flat_map(|target| self.inspect(target)).collect();
        }
        let targets = self
            .facts
            .connections
            .as_ref()
            .map(|connections| {
                connections
                    .machines
                    .iter()
                    .map(|machine| machine.id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut effects = self.inspect("local".into());
        for target in targets {
            effects.extend(self.inspect(target));
        }
        effects
    }
    fn complete(
        &mut self,
        token: u64,
        result: Option<SessionEditorResultV1>,
        error: Option<String>,
    ) -> Vec<DiagnosticsEffect> {
        if let Some(target) = self.reads.remove(&token) {
            if !self.target_available(&target) {
                return vec![];
            }
            let observed = match (&result,&error) {
                (Some(SessionEditorResultV1::Tools{tools}),None) => tools.as_slice(),
                _=> &[],
            };
            let verified = self.preparations.get_mut(&target).and_then(|a|a.preparation.verify_tools(observed));
            match (result, error) {
                (Some(SessionEditorResultV1::Tools { tools }), None) => {
                    // InspectTools can additionally report local prerequisites. Only
                    // accept facts for the requested machine, never another request's target.
                    if let Some(tool) = tools
                        .into_iter()
                        .find(|tool| tool.execution_target_id == target)
                    {
                        self.facts
                            .tools
                            .retain(|old| old.execution_target_id != target);
                        self.facts.tools.push(tool);
                    } else {
                        self.message =
                            Some("The Host did not return tools for the requested machine.".into());
                    }
                }
                (_, error) => {
                    self.message =
                        Some(error.unwrap_or_else(|| "Tool inspection was not confirmed.".into()))
                }
            }
            verified.into_iter().map(|(token,status)| DiagnosticsEffect::SetupResult {token,status}).collect()
        } else {
            self.update_preparation(token, |preparation, target| {
                preparation.complete(Some(target), result, error)
            }).unwrap_or_default()
        }
    }
    pub fn dispatch(&mut self, input: DiagnosticsInput) -> DiagnosticsOutput {
        let effects = match input {
            DiagnosticsInput::RetrySetup {token} => {
                let Some((target,row_id,recheck))=self.preparations.iter().find_map(|(id,active)|
                    active.preparation.retry(token).map(|check|(id.clone(),active.row_id.clone(),check))) else {return self.output(vec![])};
                if recheck {
                    self.preparations.get_mut(&target).unwrap().preparation.recheck();
                    self.inspect(target)
                } else {
                    let projection=self.projection();
                    let rows = if target=="local" {Some(&projection.local)} else {
                        projection.remote.iter().find(|host|host.id==target).map(|host|&host.rows)
                    };
                    if let Some(action)=rows.and_then(|rows|rows.iter().find(|r| r.id==row_id)).and_then(|r|r.action.clone())
                        .filter(|action| matches!(action, DiagnosticAction::PrepareTools{target_id,..} if target_id==&target)) {
                        return self.dispatch(DiagnosticsInput::Action{action});
                    }
                    self.preparations.get_mut(&target).unwrap().preparation.recheck();
                    self.inspect(target)
                }
            }
            DiagnosticsInput::DictateTrialSucceeded => {
                self.dictate_trial = Some((Phase::Delivered, None));
                self.trial_retry_id = None;
                vec![]
            }
            DiagnosticsInput::DictateTrialProgress { phase, error, retry_id } => {
                if !matches!(self.dictate_trial, Some((Phase::Delivered, _))) && phase != Phase::Delivered {
                    self.trial_retry_id = retry_id;
                    self.dictate_trial = Some((phase, error));
                }
                vec![]
            }
            DiagnosticsInput::Facts {
                generation,
                mut facts,
            } => {
                let host_changed = generation != self.generation || facts.host != self.facts.host;
                if self.facts.inspection_targets != facts.inspection_targets || host_changed {
                    self.message = None;
                }
                let prior_tools = std::mem::take(&mut self.facts.tools);
                let same_target = |id: &str| !host_changed
                    && Self::target_available_in(&self.facts, id)
                    && Self::target_available_in(&facts, id)
                    && Self::machine(&self.facts, id) == Self::machine(&facts, id);
                let preparations = self.preparations.len();
                self.preparations.retain(|id, _| same_target(id));
                if self.preparations.len() != preparations {
                    self.message = Some("The setup connection changed. Recheck the original machine before retrying.".into());
                }
                let visible = |facts: &DiagnosticsFacts, id: &str|
                    facts.inspection_targets.as_ref().is_none_or(|targets| targets.contains(id));
                let unchanged = |id: &str| same_target(id)
                    && visible(&self.facts, id) && visible(&facts, id)
                    && facts.inspection_supported == self.facts.inspection_supported;
                // A setup result belongs to the terminal, not the visible diagnostic page.
                self.reads.retain(|_, id| {
                    unchanged(id) || (same_target(id)
                        && self.preparations.get(id).is_some_and(|a| a.preparation.checking()))
                });
                let inspect: Vec<_> = std::iter::once("local")
                    .chain(facts.connections.iter().flat_map(|c| c.machines.iter().map(|m| m.id.as_str())))
                    .filter(|id| visible(&facts, id) && !unchanged(id) && Self::target_available_in(&facts, id))
                    .map(str::to_owned)
                    .collect();
                let retained: Vec<_> = prior_tools.into_iter()
                    .filter(|tool| unchanged(&tool.execution_target_id)
                        && !facts.tools.iter().any(|next| next.execution_target_id == tool.execution_target_id))
                    .collect();
                facts.tools.extend(retained);
                self.facts = *facts;
                self.generation = generation;
                inspect.into_iter().flat_map(|target| self.inspect(target)).collect()
            }
            DiagnosticsInput::Refresh => self.refresh(),
            DiagnosticsInput::RefreshTarget {target} => {
                if self.facts.inspection_targets.as_ref().is_some_and(|targets| !targets.contains(&target)) {
                    vec![]
                } else {
                    self.message = None;
                    self.inspect(target)
                }
            }
            DiagnosticsInput::Returned=>vec![],
            DiagnosticsInput::SetupStarted { token, error } => self.update_preparation(token, |preparation, target| {
                preparation.started(Some(target), token, error)
            }).unwrap_or_default(),
            DiagnosticsInput::SetupExited { token, exit_code } => self.update_preparation(token, |preparation, target| {
                preparation.exited(Some(target), token, exit_code)
            }).unwrap_or_default(),
            DiagnosticsInput::Complete {
                token,
                result,
                error,
            } => self.complete(token, result.map(|result| *result), error),
            DiagnosticsInput::Action { action } => {
                let projection = self.projection();
                let origin = projection
                    .local
                    .iter()
                    .chain(projection.remote_setup.iter())
                    .chain(projection.remote.iter().flat_map(|host| host.rows.iter()))
                    .find(|row| row.action.as_ref() == Some(&action));
                if let Some(origin) = origin {
                    if let DiagnosticAction::FocusSetup{setup_id}=action {
                        self.preparations.values().filter_map(|active| active.preparation.focus())
                            .find(|(_, id)| *id == setup_id)
                            .map(|(token, _)| vec![DiagnosticsEffect::FocusSetup { token, setup_id }])
                            .unwrap_or_default()
                    } else if let DiagnosticAction::PrepareTools {
                        target_id,
                        tmux,
                        codex,
                        codex_service,
                        claude,
                        claude_login,
                    } = action
                    {
                        self.begin_preparation(target_id.clone(), origin.id.clone(), SessionEditorRequestV1::PrepareTools {
                            execution_target_id: target_id,
                            tmux,
                            codex,
                            codex_service,
                            claude,
                            claude_login,
                            delivery: polar_station_protocol::ToolSetupDeliveryV1::NativePane,
                        })
                    } else {
                        if action == DiagnosticAction::TryDictate {
                            self.trial_retry_id = None;
                            self.dictate_trial = Some((Phase::Starting, None));
                        }
                        vec![DiagnosticsEffect::Present { action }]
                    }
                } else { vec![] }
            }
        };
        self.output(effects)
    }
    fn output(&self,effects:Vec<DiagnosticsEffect>)->DiagnosticsOutput {
        DiagnosticsOutput {
            projection: self.projection(),
            busy: !self.reads.is_empty() || self.preparations.values().any(|active| active.preparation.checking() || (active.preparation.is_pending() && active.preparation.focus().is_none())),
            message: self.message.clone(),
            effects,
        }
    }
    fn projection(&self)->DiagnosticsProjection {
        let mut projection=project_diagnostics(&self.facts);
        let saved = projection.dictate_card.has_valid_receipt(&self.facts).then_some((Phase::Delivered, None));
        if let (Some((phase, error)), Some(trial)) = (
            self.dictate_trial.as_ref().or(saved.as_ref()),
            projection.local.iter_mut().find(|row| row.id == "voice_trial"),
        ) {
            let (state, detail, action): (_, &str, _) = match phase {
                Phase::Starting => (DiagnosticState::Busy, "Opening microphone…", None),
                Phase::Recording => (DiagnosticState::Busy, "Recording… Stop in Dictate Preview.", None),
                Phase::Transcribing | Phase::Rewriting | Phase::Delivering =>
                    (DiagnosticState::Busy, "Transcribing…", None),
                Phase::Delivered => (DiagnosticState::Ready, "Passed", None),
                Phase::Failed => (DiagnosticState::NeedsAttention,
                    error.as_deref().unwrap_or("Dictate failed. Check audio input or try again."), Some("Try again")),
                Phase::Cancelled => (DiagnosticState::Unknown, "Test cancelled.", Some("Try again")),
                _ => (DiagnosticState::NeedsAttention, "Text did not reach the test field. Try again.", Some("Try again")),
            };
            if projection.dictate_card.primary_row.as_deref() == Some("voice_trial") || state == DiagnosticState::Busy || (phase == &Phase::Failed && self.trial_retry_id.is_some()) {
                projection.dictate_card.hidden_rows.retain(|id| id != "voice_trial");
                projection.dictate_card.status = match phase {
                    Phase::Delivered => "Verified", Phase::Failed => "Test failed",
                    Phase::Recording => "Listening", Phase::Starting => "Starting",
                    Phase::Cancelled => "Ready to try", _ => "Processing",
                }.into();
                if *phase == Phase::Delivered {
                    projection.dictate_card.verified = true;
                    projection.dictate_card.hidden_rows.clear();
                } else if projection.dictate_card.primary_row.as_deref() == Some("voice_trial") {
                    for id in ["voice_account", "voice_input_device"] {
                        if id != "voice_input_device" || error.as_deref() != Some("voice.input_signal_stuck") {
                            projection.dictate_card.hidden_rows.push(id.into());
                        }
                    }
                }
                trial.state = state;
                trial.detail = detail.into();
                trial.action = action.map(|_| DiagnosticAction::TryDictate);
                trial.action_label = action.map(str::to_owned);
                if *phase == Phase::Failed {
                    if let Some((title, message)) = error.as_deref().and_then(crate::dictate::preview::failure_copy) {
                        projection.dictate_card.status = title.into();
                        trial.detail = message.into();
                    }
                }
                if let (Phase::Failed, Some(id)) = (phase, &self.trial_retry_id) {
                    projection.dictate_card.saved_trial_id = Some(id.clone());
                    if error.as_deref() == Some("voice.input_signal_stuck") {
                        if projection.dictate_card.primary_row.as_deref() == Some("voice_trial") {
                            trial.action_label = Some("Record again".into());
                        } else {
                            trial.action = None;
                            trial.action_label = None;
                        }
                    } else {
                        let label = if error.as_deref().and_then(polar_dictate::CaptureInterruption::from_code).is_some() {
                            "Transcribe saved audio"
                        } else { "Retry transcription" };
                        trial.action = Some(DiagnosticAction::RetryDictateTrial { operation_id: id.clone() });
                        trial.action_label = Some(label.into());
                    }
                }
            }
        }
        if projection.dictate_card.verified {
            for row in &mut projection.local {
                if row.state != DiagnosticState::Ready { continue; }
                match row.id.as_str() {
                    "voice_microphone" => {
                        row.title = "Microphone access".into();
                        row.detail = match self.facts.voice.as_ref().map(|voice| voice.microphone) {
                            Some(DiagnosticPermission::NotRequired) => "Not required",
                            _ => "Allowed",
                        }.into();
                    }
                    "voice_account" | "voice_service" => {
                        row.detail = if row.id == "voice_account" { "Connected" } else { "Available" }.into();
                        // Keep the settings route available to direct navigation.
                        row.action_label = None;
                    }
                    _ => {}
                }
            }
        }
        for (target, active) in &self.preparations {
            if !active.preparation.is_pending() && !active.preparation.checking() { continue; }
            let rows = if target == "local" {
                &mut projection.local
            } else if let Some(host) = projection.remote.iter_mut().find(|host| host.id == *target) {
                &mut host.rows
            } else {
                continue;
            };
            let running = active.preparation.focus();
            // Preserve the active tool across refreshes, even if the installed state
            // changes before the interactive child exits.
            for row in rows {
                if row.id == active.row_id {
                    row.state = DiagnosticState::Busy;
                    row.detail = match (running.is_some(), row.id.as_str()) {
                        (false, _) if active.preparation.checking() => "Checking…",
                        (false, _) => "Preparing…",
                        (true, "tmux") => "Running",
                        (true, "codex" | "claude") => "Installing…",
                        (true, "codex_server") => "Starting…",
                        _ => "Signing in…",
                    }.into();
                    row.explanation = None;
                    row.action = running.map(|(_, id)| DiagnosticAction::FocusSetup { setup_id: id.into() });
                    row.action_label = running.map(|_| "Show setup Pane".into());
                } else if matches!(row.action, Some(DiagnosticAction::PrepareTools { .. })) {
                    // Keep the button visible but never dispatch another install on this target.
                    row.action = None;
                }
            }
        }
        projection
    }
    fn preparation_outcome(&mut self,target:Option<String>,outcome:PreparationOutcome)->Vec<DiagnosticsEffect> {
        match outcome {
            PreparationOutcome::Launch{token,setup,replace_setup_id}=>vec![DiagnosticsEffect::LaunchSetup{token,setup,replace_setup_id}],
            PreparationOutcome::Running=>vec![],
            PreparationOutcome::Recheck{message,..}=>{
                self.message=message;
                let target=target.expect("completed setup target");
                self.reads.retain(|_,pending|*pending!=target);
                self.inspect(target)
            }
            PreparationOutcome::Stale=>{self.message=Some("The selected machine changed. Reconnect and check its tools.".into());vec![]}
            PreparationOutcome::Failed(message)=>{self.message=Some(message);vec![]}
            PreparationOutcome::Ignored=>vec![],
        }
    }
}


