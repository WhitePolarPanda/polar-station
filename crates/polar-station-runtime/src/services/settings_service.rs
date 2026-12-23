use std::sync::Arc;
use std::time::Duration;

use polar_station_protocol::{
    ApplicationStateApiV1, CodexNotifyConfigStateV1, ProtocolError, SettingsCommandV1,
    SettingsRequestEnvelopeV1, SettingsResponseEnvelopeV1, SettingsResultV1, PROTOCOL_VERSION,
};
use polar_station_settings::{SettingsSectionUpdateV1, SettingsV1, TmuxStatusFacts};
use polar_station_store_sqlite::{SettingsRepository, UpdateError};

use super::{
    application_state::ApplicationStatePublisher,
    codex_config::{
        default_codex_config_path, inspect_codex_notify,
        station_notify_command, CodexNotifyConfigStatus,
    },
    session_lifecycle::SessionLifecycle,
    session_registry::SessionRegistry,
    session_summary_provider::AdamSummaryProvider,
};
use crate::{ssh_connection_manager::SshConnectionManager, target_registry::TargetRegistry};

#[derive(Clone, Copy)]
pub struct SettingsSessionAccess<'a> {
    pub lifecycle: &'a SessionLifecycle,
    pub terminals: &'a super::terminal_runtime::TerminalConsumerRegistry,
    pub targets: &'a TargetRegistry,
    pub ssh: &'a SshConnectionManager,
    #[cfg(feature = "codex-control")]
    pub codex: Option<&'a super::codex_control::CodexControlService>,
}

type SettingsOutcome = Result<(u64, SettingsResultV1), (&'static str, String, bool)>;



#[derive(Clone)]
pub struct SettingsService {
    repository: Arc<SettingsRepository>,
    sessions: SessionRegistry,
    events: ApplicationStatePublisher,
}

impl SettingsService {
    pub async fn open(
        repository: SettingsRepository,
        sessions: SessionRegistry,
        events: ApplicationStatePublisher,
    ) -> anyhow::Result<Self> {
        let settings = repository.load_or_initialize()?;
        let provider = AdamSummaryProvider::from_settings(&settings.session_summary, &repository)
            .map_err(anyhow::Error::msg)?;
        sessions
            .set_summary_provider(
                provider,
                Duration::from_millis(settings.monitoring.quiet_period_ms),
            )
            .await;
        Ok(Self {
            repository: Arc::new(repository),
            sessions,
            events,
        })
    }

    pub async fn dispatch(
        &self,
        request: SettingsRequestEnvelopeV1,
        session_access: SettingsSessionAccess<'_>,
    ) -> SettingsResponseEnvelopeV1 {
        let request_id = request.request_id.clone();
        let outcome = match request.command {
            SettingsCommandV1::GetProjection { tmux_preview, workspace_name } => {
                let facts = match tmux_preview {
                    Some(pane) => session_access
                        .lifecycle
                        .preview_status_bar(session_access, &pane, workspace_name.as_deref())
                        .await
                        .ok(),
                    None => None,
                };
                self.projection_result(facts)
            }
            SettingsCommandV1::GetColumbusPrompt => self.repository.load_columbus_prompt()
                .map(Self::project_columbus_prompt)
                .map_err(|e| ("settings_unavailable", e.to_string(), true)),
            SettingsCommandV1::UpdateColumbusPrompt { instruction } => request.expected_revision
                .ok_or(("revision_required", "Prompt revision required".to_owned(), false))
                .and_then(|revision| self.repository.update_columbus_prompt(revision, instruction)
                    .map(Self::project_columbus_prompt)
                    .map_err(|error| match error {
                        UpdateError::RevisionConflict { .. } => ("revision_conflict", error.to_string(), true),
                        _ => ("settings_update_failed", error.to_string(), false),
                    })),
            SettingsCommandV1::PatchAppearance { patch } => {
                self.update(request.expected_revision, SettingsSectionUpdateV1::PatchAppearance(patch)).await
            }
            SettingsCommandV1::UpdateAppearance { value } => {
                self.update(
                    request.expected_revision,
                    SettingsSectionUpdateV1::Appearance(value),
                )
                .await
            }
            SettingsCommandV1::UpdateAttention { value } => {
                self.update(
                    request.expected_revision,
                    SettingsSectionUpdateV1::Attention(value),
                )
                .await
            }
            SettingsCommandV1::UpdateMonitoring { value } => {
                self.update(
                    request.expected_revision,
                    SettingsSectionUpdateV1::Monitoring(value),
                )
                .await
            }
            SettingsCommandV1::UpdateSessionSummary { value } => {
                self.update(
                    request.expected_revision,
                    SettingsSectionUpdateV1::SessionSummary(value),
                )
                .await
            }
            SettingsCommandV1::UpdateTmuxStatusBar {
                value,
                workspace_sessions,
                workspace_name,
                tmux_purpose,
            } => {
                let _save = session_access.lifecycle.status_edits.write().await;
                match self.save(
                    request.expected_revision,
                    SettingsSectionUpdateV1::TmuxStatusBar(value),
                ) {
                    Ok(settings) => {
                        let warning = session_access
                            .lifecycle
                            .refresh_workspace_status_bar(
                                session_access,
                                workspace_sessions,
                                &settings.tmux_status_bar,
                                workspace_name.as_deref(),
                                tmux_purpose.as_deref(),
                            )
                            .await;
                        self.events.publish(ApplicationStateApiV1::SettingsV1);
                        Ok(Self::project(settings, warning, None))
                    }
                    Err(error) => Err(error),
                }
            }
            SettingsCommandV1::TestSessionSummaryProvider { value } => {
                match AdamSummaryProvider::test_settings(&value, &self.repository).await {
                    Ok(summary) => Ok((0, SettingsResultV1::ProviderTested { summary })),
                    Err(message) => Err(("provider_test_failed", message, true)),
                }
            }
            SettingsCommandV1::GetCodexNotifyStatus {
                execution_target_id,
            } => Ok((0, codex_notify_status(&execution_target_id))),
            SettingsCommandV1::ConfigureCodexNotify {
                execution_target_id,
            } => Ok((0, SettingsResultV1::CodexNotifyStatus {
                execution_target_id,
                status: CodexNotifyConfigStateV1::Unsupported,
            })),
        };
        let (revision, result) = match outcome {
            Ok(value) => value,
            Err((code, message, retryable)) => {
                let projection = self.repository.load().ok().flatten();
                let revision = projection.as_ref().map_or(0, |value| value.revision);
                (
                    revision,
                    SettingsResultV1::Error {
                        error: ProtocolError::new(code, &message, retryable),
                        tmux_status_bar: projection
                            .as_ref()
                            .map(|settings| settings.tmux_status_bar.clone()),
                        projection,
                    },
                )
            }
        };
        SettingsResponseEnvelopeV1 {
            protocol_version: PROTOCOL_VERSION,
            api: request.api,
            request_id,
            revision,
            result,
        }
    }

    fn project_columbus_prompt(settings: polar_station_settings::ColumbusPromptSettings) -> (u64, SettingsResultV1) {
        let mut output_schema = polar_station_settings::columbus_review_schema(0, 2);
        output_schema["examples"] = serde_json::json!([{"title":"Terminal font size","summary":"One matching session","perspective":"Terminal appearance","topic_notes":[{"path":["Terminal","Font size"],"explanation":"Questions about the size of terminal text."}],"suggestions":["Includes a measurement"],"decisions":[{"key":0,"relevance":"direct","paraphrase":"Asked about the size of terminal text.","reason":"The user asked about terminal font size.","topics":[{"path":["Terminal","Font size"],"reason":"User input mentions terminal text size.","evidence":0,"existing":null}],"keywords":["terminal font"]}],"omitted":[1]}]);
        (settings.revision, SettingsResultV1::ColumbusPrompt { settings, default_instruction: polar_station_settings::DEFAULT_COLUMBUS_REVIEW.into(), output_schema })
    }

    fn projection_result(&self, facts: Option<TmuxStatusFacts>) -> SettingsOutcome {
        let projection = self
            .repository
            .load()
            .map_err(|error| ("settings_unavailable", error.to_string(), true))?
            .unwrap_or_default();
        Ok(Self::project(projection, None, facts))
    }

    async fn update(
        &self,
        expected_revision: Option<u64>,
        update: SettingsSectionUpdateV1,
    ) -> SettingsOutcome {
        let settings = self.save(expected_revision, update)?;
        let provider = AdamSummaryProvider::from_settings(&settings.session_summary, &self.repository)
            .map_err(|message| ("provider_configuration_invalid", message, false))?;
        self.sessions
            .set_summary_provider(
                provider,
                Duration::from_millis(settings.monitoring.quiet_period_ms),
            )
            .await;
        self.events.publish(ApplicationStateApiV1::SettingsV1);
        Ok(Self::project(settings, None, None))
    }

    fn save(
        &self,
        expected_revision: Option<u64>,
        update: SettingsSectionUpdateV1,
    ) -> Result<SettingsV1, (&'static str, String, bool)> {
        let expected = expected_revision.ok_or((
            "revision_required",
            "Settings update requires a revision".to_owned(),
            false,
        ))?;
        match self.repository.update_section(expected, update) {
            Ok(settings) => Ok(settings),
            Err(UpdateError::RevisionConflict { .. }) => Err((
                "revision_conflict",
                "Settings changed; reload and retry".to_owned(),
                true,
            )),
            Err(error) => Err(("settings_update_failed", error.to_string(), true)),
        }
    }

    fn project(
        settings: SettingsV1,
        tmux_status_warning: Option<String>,
        tmux_status_facts: Option<TmuxStatusFacts>,
    ) -> (u64, SettingsResultV1) {
        (
            settings.revision,
            SettingsResultV1::Projection {
                tmux_status_bar: Some(settings.tmux_status_bar.clone()),
                tmux_status_warning,
                tmux_status_facts,
                theme_projection: Box::new(settings.appearance.theme.projection()),
                projection: settings,
            },
        )
    }
}

fn codex_notify_status(execution_target_id: &str) -> SettingsResultV1 {
    let status = if execution_target_id != "local" {
        CodexNotifyConfigStateV1::Unsupported
    } else {
        let status = default_codex_config_path()
            .and_then(|path| {
                let command = station_notify_command()?;
                Ok(inspect_codex_notify(&path, &command))
            })
            .unwrap_or(CodexNotifyConfigStatus::Invalid);
        match status {
            CodexNotifyConfigStatus::Missing => CodexNotifyConfigStateV1::Missing,
            CodexNotifyConfigStatus::Configured => CodexNotifyConfigStateV1::Configured,
            CodexNotifyConfigStatus::Conflict => CodexNotifyConfigStateV1::Conflict,
            CodexNotifyConfigStatus::Invalid => CodexNotifyConfigStateV1::Invalid,
            CodexNotifyConfigStatus::Unsafe => CodexNotifyConfigStateV1::Unsafe,
        }
    };
    SettingsResultV1::CodexNotifyStatus {
        execution_target_id: execution_target_id.to_owned(),
        status,
    }
}
