//! Original single setup attempt, driven by native PTY lifecycle events.
//! Focus and mounting never establish success; actual readiness is rechecked.
use polar_station_protocol::{SessionEditorResultV1, ToolSetupLaunchV1};

/// Copy for the native task surface; it does not create or resume a workflow.
#[derive(Debug, serde::Serialize)]
pub struct ToolSetupCopy {
    pub checking: &'static str,
    pub close: &'static str,
    pub restored_title: &'static str,
    pub restored_detail: &'static str,
    pub close_title: &'static str,
    pub close_detail: &'static str,
    pub keep: &'static str,
    pub stop: &'static str,
}
pub fn tool_setup_copy() -> ToolSetupCopy {
    ToolSetupCopy {
        checking: "Checking setup…",
        close: "Close",
        restored_title: "Previous setup",
        restored_detail: "This setup Pane was restored without its process. Recheck the machine in Setup & diagnostics. Installation is never restarted automatically.",
        close_title: "Stop setup and close this Pane?",
        close_detail: "Setup is still running. Closing interrupts it; check the machine before starting another installation.",
        keep: "Keep running", stop: "Stop and close",
    }
}

#[derive(Debug)]
enum Phase {
    Preparing,
    Launching(String),
    Running(String),
}
#[derive(Debug)]
struct Pending {
    token: u64,
    source_target: String,
    execution_target: String,
    phase: Phase,
}
#[derive(Debug, Default)]
pub(super) struct ToolPreparation {
    pending: Option<Pending>,
    goal: Option<Box<polar_station_protocol::SessionEditorRequestV1>>,
    review: Option<Review>,
}
/// Retain only identity and requested prerequisites, never the command or PTY input.
#[derive(Debug)]
struct Review {
    setup_id: String,
    token: u64,
    source: String,
    code: Option<u32>,
    checking: bool,
    recheck: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SetupStatus {
    pub setup_id: String,
    pub close: bool,
    pub detail: String,
    pub action: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verification {
    Ready,
    Missing(&'static str),
    Unknown,
}

impl ToolPreparation {
    pub fn start_tools(
        &mut self,
        token: u64,
        source: String,
        request: &polar_station_protocol::SessionEditorRequestV1,
    ) {
        let polar_station_protocol::SessionEditorRequestV1::PrepareTools {
            execution_target_id,
            ..
        } = request
        else {
            return;
        };
        if self.goal.as_deref() != Some(request) {
            self.review = None;
        }
        self.goal = Some(Box::new(request.clone()));
        self.start(token, source, execution_target_id.clone());
    }

    pub fn service_target(&self) -> Option<String> {
        match self.goal.as_deref()? {
            polar_station_protocol::SessionEditorRequestV1::PrepareTools {
                execution_target_id,
                codex_service: true,
                ..
            } if self.checking() => Some(execution_target_id.clone()),
            _ => None,
        }
    }
    pub fn checking(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.checking)
    }

    pub fn retry(&self, token: u64) -> Option<bool> {
        self.review
            .as_ref()
            .filter(|r| !self.is_pending() && !r.checking && r.token == token)
            .map(|r| r.recheck)
    }

    pub fn recheck(&mut self) {
        if let Some(r) = &mut self.review {
            r.checking = true;
        }
    }

    pub fn verify_tools(
        &mut self,
        tools: &[polar_station_protocol::SessionTargetToolsV1],
    ) -> Option<(u64, SetupStatus)> {
        use polar_station_protocol::{
            SessionEditorRequestV1::PrepareTools, SessionToolStateV1 as Tool,
            SetupAuthenticationV1 as Auth,
        };
        use Verification::*;
        let PrepareTools {
            execution_target_id,
            tmux,
            codex,
            codex_service,
            claude,
            claude_login,
            ..
        } = self.goal.as_deref()?
        else {
            return None;
        };
        let Some(t) = tools
            .iter()
            .find(|t| &t.execution_target_id == execution_target_id)
        else {
            return self.verify(Unknown);
        };
        let checks = t.setup_checks.as_ref();
        let mut result = Ready;
        for (needed, state, why) in [
            (*tmux, Some(t.tmux), "tmux is still missing."),
            (*codex, Some(t.codex), "Codex is still missing."),
            (*claude, t.claude, "Claude is still missing."),
        ] {
            if needed && state != Some(Tool::Available) {
                result = if state == Some(Tool::Missing) {
                    Missing(why)
                } else {
                    Unknown
                };
                break;
            }
        }
        if result == Ready && *tmux && t.tmux_setup == Some(polar_station_protocol::TmuxSetupV1::NeedsSetup) {
            result = Missing("tmux setup is incomplete. Existing sessions are unchanged.");
        }
        if result == Ready && *claude_login {
            result = match checks.and_then(|c| c.claude_auth) {
                Some(Auth::Ready) => Ready,
                Some(Auth::SignInRequired) => Missing("Claude still requires sign-in."),
                _ => Unknown,
            };
        }
        if result == Ready && *codex_service {
            result = match (
                checks.and_then(|c| c.codex_auth),
                checks.and_then(|c| c.codex_server_ready),
            ) {
                (Some(Auth::SignInRequired), _) => Missing("Codex still requires sign-in."),
                (_, Some(true)) => Ready,
                (_, Some(false)) => Missing("The Codex App Server is not ready."),
                _ => Unknown,
            };
        }
        self.verify(result)
    }

    pub fn verify(&mut self, result: Verification) -> Option<(u64, SetupStatus)> {
        let r = self.review.as_mut().filter(|r| r.checking)?;
        r.checking = false;
        let close = r.code == Some(0) && result == Verification::Ready;
        let detail = match (r.code, result) {
            (Some(0), Verification::Ready) => String::new(),
            (None, _) => "Setup was interrupted or its result could not be confirmed.".into(),
            (Some(n), _) if n != 0 => format!("Command failed (exit {n})."),
            (_, Verification::Missing(reason)) => reason.into(),
            _ => "Could not verify setup on the original machine.".into(),
        };
        r.recheck = !matches!(result, Verification::Missing(_));
        let action = if close || result == Verification::Ready {
            None
        } else if r.recheck {
            Some("Recheck".into())
        } else {
            Some("Retry".into())
        };
        let status = SetupStatus {
            setup_id: r.setup_id.clone(),
            close,
            detail,
            action,
        };
        let token = r.token;
        if close {
            self.review = None;
        }
        Some((token, status))
    }
}
pub(super) enum PreparationOutcome {
    Launch {
        replace_setup_id: Option<String>,
        token: u64,
        setup: ToolSetupLaunchV1,
    },
    Running,
    Recheck {
        message: Option<String>,
    },
    Ignored,
    Stale,
    Failed(String),
}
impl ToolPreparation {
    pub fn start(&mut self, token: u64, source: String, target: String) {
        if self.review.as_ref().is_some_and(|r| r.source != source) {
            self.review = None;
        }
        self.pending = Some(Pending {
            token,
            source_target: source,
            execution_target: target,
            phase: Phase::Preparing,
        });
    }
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn token(&self) -> Option<u64> {
        self.pending.as_ref().map(|pending| pending.token)
    }
    pub fn matches(&self, token: u64) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|p| p.token == token && matches!(p.phase, Phase::Preparing))
    }
    pub fn focus(&self) -> Option<(u64, &str)> {
        let pending = self.pending.as_ref()?;
        if let Phase::Running(id) = &pending.phase {
            Some((pending.token, id))
        } else {
            None
        }
    }
    pub fn complete(
        &mut self,
        source: Option<&str>,
        result: Option<SessionEditorResultV1>,
        error: Option<String>,
    ) -> PreparationOutcome {
        let Some(pending) = &mut self.pending else {
            return PreparationOutcome::Ignored;
        };
        if !matches!(pending.phase, Phase::Preparing) {
            return PreparationOutcome::Ignored;
        }
        if source != Some(pending.source_target.as_str()) {
            self.pending = None;
            return PreparationOutcome::Stale;
        }
        match (result, error) {
            (Some(SessionEditorResultV1::ToolsPrepared { setup }), None)
                if setup.execution_target_id == pending.execution_target
                    && setup.validate().is_ok() =>
            {
                pending.phase = Phase::Launching(setup.id.clone());
                PreparationOutcome::Launch {
                    replace_setup_id: self.review.as_ref().map(|r| r.setup_id.clone()),
                    token: pending.token,
                    setup,
                }
            }
            (_, error) => {
                self.pending = None;
                PreparationOutcome::Failed(error.unwrap_or_else(||"The Host did not prepare a setup Pane for the requested machine. Update the Host and retry.".into()))
            }
        }
    }
    pub fn started(
        &mut self,
        source: Option<&str>,
        token: u64,
        error: Option<String>,
    ) -> PreparationOutcome {
        let Some(pending) = &mut self.pending else {
            return PreparationOutcome::Ignored;
        };
        if pending.token != token || !matches!(pending.phase, Phase::Launching(_)) {
            return PreparationOutcome::Ignored;
        }
        if source != Some(pending.source_target.as_str()) {
            self.pending = None;
            return PreparationOutcome::Stale;
        }
        if let Some(error) = error {
            self.pending = None;
            return PreparationOutcome::Failed(error);
        }
        let Phase::Launching(id) = &pending.phase else {
            unreachable!()
        };
        pending.phase = Phase::Running(id.clone());
        PreparationOutcome::Running
    }
    pub fn exited(
        &mut self,
        source: Option<&str>,
        token: u64,
        exit_code: Option<u32>,
    ) -> PreparationOutcome {
        let Some(pending) = &self.pending else {
            return PreparationOutcome::Ignored;
        };
        if pending.token != token || matches!(pending.phase, Phase::Preparing) {
            return PreparationOutcome::Ignored;
        }
        let current = source == Some(pending.source_target.as_str());
        if let (true, Phase::Running(id) | Phase::Launching(id)) = (current, &pending.phase) {
            self.review = Some(Review {
                token,
                setup_id: id.clone(),
                source: pending.source_target.clone(),
                code: exit_code,
                checking: true,
                recheck: false,
            });
        }
        self.pending = None;
        if !current {
            return PreparationOutcome::Stale;
        }
        PreparationOutcome::Recheck {
            message: match exit_code {
                Some(0) => None,
                Some(code) => Some(format!("Setup exited with status {code}. Check its output; rechecking the machine.")),
                None => Some("Setup was interrupted or its result is unknown. Rechecking does not restart it.".into()),
            },
        }
    }
}


