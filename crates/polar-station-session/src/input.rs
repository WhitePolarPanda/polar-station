//! Terminal effects cannot enumerate or present Sessions.
use super::*;

/// The input bar can resolve exactly one target. Management requests use
/// the separate authenticated session API.
/// ```
/// use polar_station_session::{InputJob, InputRequest, ResolveInput};
/// let input = ResolveInput { target_id:"local".into(), session_id:"$1".into(), pane_id:None };
/// let job = InputJob { request_id:"select".into(), request:InputRequest::ResolveInput { input } };
/// ```
/// ```compile_fail,E0308
/// use polar_station_session::{InputJob, LocalRequest, ListRequest};
/// let request = LocalRequest::List { input:ListRequest { target_id:None } };
/// let job = InputJob { request_id:"list".into(), request };
/// ```
/// ```compile_fail,E0308
/// use polar_station_session::{InputJob, LocalRequest, ShowRequest};
/// fn job(input: ShowRequest) -> InputJob {
///     let request = LocalRequest::Show {principal:"station-input".into(), input};
///     InputJob {request_id:"show".into(),request}
/// }
/// ```
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputJob {
    pub request_id: String,
    pub request: InputRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputRequest {
    ResolveInput {
        input: ResolveInput,
    },
    Send {
        principal: String,
        input: SendRequest,
    },
    Receipt {
        principal: String,
        input: ReceiptRequest,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveInput {
    pub target_id: String,
    pub session_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
}

impl ResolveInput {
    /// A layout can outlive its tmux server. Management callers may use live
    /// IDs, but the saved desktop selection must identify the original work.
    pub fn validate_desktop(&self) -> Result<()> {
        ensure!(
            self.session_id.strip_prefix("station-session-")
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            "Select the original Session before sending"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputResolution {
    /// An app-server recipient carries no terminal capability.
    Codex {
        target_id: String,
        session_id: String,
        source: Box<discovery::SessionSource>,
        #[serde(skip_serializing_if = "Option::is_none")]
        agent: Option<Box<AgentContext>>,
    },
    Ready(Box<SelectedSession>),
    Pending,
    Conflict,
    Gone,
    Unauthorized,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedSession {
    pub source_host_id: String,
    pub host_epoch: String,
    pub source_host_name: String,
    pub target_label: String,
    pub session: SessionView,
}

impl InputResolution {
    pub fn matches_selection(&self, target: &str, session: &str, pane: Option<&str>) -> bool {
        match self {
            Self::Codex { target_id, session_id, source, .. } => {
                pane.is_none() && target_id == target && session_id == session
                    && [&source.owner, &source.endpoint, &source.thread]
                        .into_iter().all(|v| identifier(v).is_ok())
            }
            Self::Ready(selected) => selected.matches(target, session, pane),
            _ => true,
        }
    }
}

impl SelectedSession {
    pub fn matches(&self, target: &str, session: &str, pane: Option<&str>) -> bool {
        let row = &self.session;
        row.target_id == target
            && (row.session_id == session || row.managed_reference.as_deref() == Some(session))
            && row.panes.len() <= 1
            && row.panes.iter().all(|p| {
                let r = &p.reference;
                r.validate().is_ok()
                    && r.source_host_id == self.source_host_id
                    && r.host_epoch == self.host_epoch
                    && r.target_id == target
                    && r.session_id == row.session_id
                    && pane.map_or(p.active, |id| r.pane_id == id)
            })
    }
}

impl SessionRuntime {
    pub async fn resolve_input(&self, input: ResolveInput) -> Result<InputResolution> {
        identifier(&input.target_id)?;
        identifier(&input.session_id)?;
        if let Some(id) = &input.pane_id {
            identifier(id)?;
        }
        let result = self.backend()?.resolve_input(input.clone()).await?;
        if !result.matches_selection(&input.target_id, &input.session_id, input.pane_id.as_deref()) {
            return Ok(InputResolution::Conflict);
        }
        Ok(result)
    }

    pub async fn selected_session(
        &self,
        reference: &SessionReference,
    ) -> Result<Option<Box<SelectedSession>>> {
        reference.validate()?;
        let result = self
            .resolve_input(ResolveInput {
                target_id: reference.target_id.clone(),
                session_id: reference.session_id.clone(),
                pane_id: Some(reference.pane_id.clone()),
            })
            .await?;
        Ok(match result {
            InputResolution::Ready(selected)
                if selected
                    .session
                    .panes
                    .first()
                    .is_some_and(|p| p.available && p.reference == *reference) =>
            {
                Some(selected)
            }
            _ => None,
        })
    }
}


