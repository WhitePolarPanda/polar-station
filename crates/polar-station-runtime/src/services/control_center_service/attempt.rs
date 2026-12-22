//! The operation receipt survives the bounded execution that produced it.
use super::super::session_store::SessionStore;
use std::{
    future::Future,
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::time::Instant;

tokio::task_local! {
    static REPORT: Box<dyn Fn(&'static str) + Send + Sync>;
    static DEADLINE: Instant;
    static ATTEMPT: Context;
}

pub async fn with_desktop_deadline<T>(
    unix_ms: Option<u64>,
    report: impl Fn(&'static str) + Send + Sync + 'static,
    work: impl Future<Output = T>,
) -> T {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let budget = unix_ms.map_or(Duration::from_secs(15), |ms| {
        Duration::from_millis(ms).saturating_sub(now)
    });
    REPORT
        .scope(
            Box::new(report),
            DEADLINE.scope(Instant::now() + budget.min(Duration::from_secs(15)), work),
        )
        .await
}

struct Context {
    store: SessionStore,
    key: String,
    stage: Mutex<&'static str>,
}

pub(crate) fn checkpoint(
    stage: &'static str,
    target: Option<&str>,
    endpoint: Option<&str>,
    thread: Option<&str>,
    terminal: Option<&str>,
) -> Result<(), &'static str> {
    ATTEMPT
        .try_with(|ctx| {
            if Instant::now() >= deadline() {
                return Err("session_attempt_timeout");
            }
            let _ = REPORT.try_with(|report| report(stage));
            *ctx.stage.lock().unwrap_or_else(|e| e.into_inner()) = stage;
            ctx.store
                .operation_step(
                    ctx.key.clone(),
                    stage.into(),
                    target.map(str::to_owned),
                    endpoint.map(str::to_owned),
                    thread.map(str::to_owned),
                    terminal.map(str::to_owned),
                )
                .map_err(|_| "session_receipt_unavailable")
        })
        .unwrap_or(Ok(()))
}

pub(in crate::services) fn deadline() -> Instant {
    DEADLINE
        .try_with(|d| *d)
        .unwrap_or_else(|_| Instant::now() + Duration::from_secs(15))
}

pub(super) async fn run<T>(
    store: SessionStore,
    key: String,
    work: impl Future<Output = T>,
) -> Result<T, &'static str> {
    let deadline = deadline();
    ATTEMPT
        .scope(
            Context {
                store,
                key,
                stage: Mutex::new("Host admission"),
            },
            async {
                if Instant::now() < deadline {
                    if let Ok(result) = tokio::time::timeout_at(deadline, work).await {
                        return Ok(result);
                    }
                }
                Err(ATTEMPT.with(|ctx| *ctx.stage.lock().unwrap_or_else(|e| e.into_inner())))
            },
        )
        .await
}

use super::super::session_lifecycle::OperationAdmission;
use polar_station_protocol::{
    AgentProviderV1, AgentSessionResumeV1, AgentStartModeV1, ControlCenterCommandV1,
    ControlCenterIntentV1, ControlCenterResponseEnvelopeV1, ControlCenterResultV1,
};

pub(super) fn resume_hint(store: &SessionStore, key: &str) -> Option<AgentSessionResumeV1> {
    let progress = store.operation_progress(key).ok()?;
    Some(AgentSessionResumeV1 {
        execution_target_id: progress.target?,
        endpoint_id: progress.endpoint?,
        thread_id: progress.thread?,
    })
}

pub(super) fn recover(
    store: &SessionStore,
    key: &str,
    command: &mut ControlCenterCommandV1,
    admission: OperationAdmission,
) -> anyhow::Result<OperationAdmission> {
    let interrupted=match &admission {
        OperationAdmission::Unknown=>true,
        OperationAdmission::Completed(saved)=>serde_json::from_str::<ControlCenterResponseEnvelopeV1>(saved).is_ok_and(|r|matches!(r.result,
            ControlCenterResultV1::Error { error, .. } if matches!(error.code.as_str(),"session_attempt_timeout"|"codex_request_timeout"|"codex_terminal_failed"|"codex_result_unknown"))),
        _=>false,
    };
    if !interrupted {
        return Ok(admission);
    }
    let progress = store.operation_progress(key)?;
    let ControlCenterCommandV1::SubmitIntent { intent } = command else {
        return Ok(admission);
    };
    match (intent, progress.thread) {
        (
            ControlCenterIntentV1::CreateAgentSession { mode: AgentStartModeV1::Resume, codex_options, .. },
            _,
        ) if !codex_options.fork => {}
        (
            ControlCenterIntentV1::CreateAgentSession {
                mode, session_id, session_ids, codex_options, ..
            },
            Some(thread),
        ) => {
            *mode = AgentStartModeV1::Resume;
            *session_id = Some(thread);
            session_ids.clear();
            let tui_workspace = codex_options.tui_workspace;
            *codex_options = polar_station_protocol::CodexRunOptionsV1 { tui_workspace, ..Default::default() };
        }
        (
            intent @ (ControlCenterIntentV1::CreateCodexSession { .. }
            | ControlCenterIntentV1::QuickCreateSession { .. }),
            Some(thread),
        ) => {
            let (Some(target), Some(endpoint)) = (progress.target, progress.endpoint) else {
                return Ok(admission);
            };
            let yolo = matches!(
                intent,
                ControlCenterIntentV1::CreateCodexSession { yolo: true, .. }
            );
            let mut codex_options = match intent {
                ControlCenterIntentV1::CreateCodexSession { codex_options, .. } => codex_options.clone(),
                _ => Default::default(),
            };
            // The already-created conversation owns its saved model settings.
            codex_options.model_provider = None;
            codex_options.profile_name = None;
            codex_options.expected_profile_revision = None;
            codex_options.model = None;
            codex_options.reasoning_effort = None;
            *intent = ControlCenterIntentV1::CreateAgentSession {
                execution_target_id: target,
                provider: AgentProviderV1::Codex,
                mode: AgentStartModeV1::Resume,
                name: String::new(),
                working_directory: None,
                endpoint_id: Some(endpoint),
                session_id: Some(thread),
                session_ids: vec![],
                yolo,
                open_terminal: true,
                open_local_cli: false,
                codex_options,
            };
        }
        // In these stages no request to allocate a new upstream Thread has been issued.
        (_, None)
            if matches!(
                progress.stage.as_str(),
                "admitted" | "checking the terminal" | "checking the Codex launcher"
            ) => {}
        _ => return Ok(admission),
    }
    store.resume_operation(key.to_owned())?;
    Ok(OperationAdmission::Started)
}


