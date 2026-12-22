use super::*;
struct AdamCleanupState {
    runner: polar_inhouse_backend_adam::AdamAgentRunner,
    session: polar_transcreation::EditSession,
}
pub struct AdamCleanup {
    editor: Option<(String, u64)>,
    model: String,
    settings: Option<polar_station_store_sqlite::SettingsRepository>,
    state: tokio::sync::Mutex<AdamCleanupState>,
    owner: String,
    learning: Option<Arc<polar_transcreation::learning::LearningRuntime>>,
}
impl AdamCleanup {
    pub(super) fn direct(
        owner: String,
        editor: (String, u64),
        model: String,
        runner: polar_inhouse_backend_adam::AdamAgentRunner,
    ) -> Self {
        Self {
            owner,
            editor: Some(editor),
            model,
            settings: None,
            learning: None,
            state: Mutex::new(AdamCleanupState {
                runner,
                session: Default::default(),
            }),
        }
    }
    pub fn with_settings(
        mut self,
        settings: polar_station_store_sqlite::SettingsRepository,
    ) -> Self {
        self.settings = Some(settings);
        self
    }
    pub fn with_learning(
        mut self,
        learning: Arc<polar_transcreation::learning::LearningRuntime>,
    ) -> Self {
        self.learning = Some(learning);
        self
    }
    pub fn new(
        owner: String,
        credentials: Arc<dyn polar_inhouse_backend_adam::AdamOAuthCredentialResolver>,
    ) -> Result<Self> {
        let config = profiles::account_config("dictate")?;
        Ok(Self {
            editor: None,
            model: config.backend.model.clone(),
            owner,
            learning: None,
            settings: None,
            state: tokio::sync::Mutex::new(AdamCleanupState {
                runner: polar_inhouse_backend_adam::AdamAgentRunner::new(config)
                    .with_oauth_credential_resolver(credentials),
                session: polar_transcreation::EditSession::default(),
            }),
        })
    }
}
#[async_trait::async_trait]
impl TranscriptCleanup for AdamCleanup {
    async fn clean_observed(
        &self,
        recording_id: Option<&str>,
        request: polar_transcreation::EditRequest,
        observer: Box<dyn polar_transcreation::InhouseTurnEventHandler + Send>,
    ) -> Result<String> {
        self.edit(request, recording_id, Some(observer)).await
    }

    async fn prepare_recording(&self, recording: &polar_dictate::Recording) -> Result<()> {
        let Ok(mut state) = self.state.try_lock() else {
            return Ok(());
        };
        let turn_ref = polar_inhouse_contract::InhouseBackendTurnRef {
            owner_id: self.owner.clone(),
            thread_id: format!("dictate:{}", recording.id),
            inhouse_polar_id: "dictate".into(),
            request_message_id: recording.id.clone(),
            backend_profile_id: "dictate-cleanup".into(),
        };
        polar_transcreation::prepare_execution(&mut state.runner, &turn_ref).await?;
        Ok(())
    }
    async fn clean(&self, request: polar_transcreation::EditRequest) -> Result<String> {
        self.edit(request, None, None).await
    }
    async fn clean_recording(
        &self,
        recording_id: &str,
        request: polar_transcreation::EditRequest,
    ) -> Result<String> {
        self.edit(request, Some(recording_id), None).await
    }
    async fn release_recording(&self, recording_id: &str) {
        let mut state = self.state.lock().await;
        state.session.release_scope(recording_id);
    }
}
impl AdamCleanup {
    async fn edit(
        &self,
        mut request: polar_transcreation::EditRequest,
        recording_id: Option<&str>,
        mut observer: Option<Box<dyn polar_transcreation::InhouseTurnEventHandler + Send>>,
    ) -> Result<String> {
        let started = std::time::Instant::now();
        let mut rules_revision = 0;
        let mut learned = json!({"status":"not_collected"});
        if let Some(learning) = &self.learning {
            if let Ok(state) = learning.state() {
                rules_revision = state.preferences.revision;
                let english = matches!(
                    request.edit,
                    polar_transcreation::EditKind::CleanupTranslateEnglish { .. }
                );
                let rules = state.preferences.reference_for(
                    request.project.as_deref(),
                    english,
                    self.editor.as_ref(),
                );
                learned = json!({"status":"prepared","revision":rules_revision,"rules":rules,"included":false});
                if !rules.is_empty() {
                    if let polar_transcreation::EditKind::CleanupTranscript { context }
                    | polar_transcreation::EditKind::CleanupTranslateEnglish { context } =
                        &mut request.edit
                    {
                        let value = serde_json::to_string(
                            &json!({"nearby_context":context,"confirmed_personal_terminology":rules}),
                        )?;
                        if value.len() <= 16 * 1024 {
                            *context = Some(value);
                            learned["included"] = json!(true);
                        }
                    }
                }
            }
        }
        if let Some(observer) = observer.as_mut() {
            observer
                .on_input_snapshot(polar_transcreation::InhouseInputSnapshot {
                    request_id: request.operation_id.clone(),
                    channel: "learning".into(),
                    status: "prepared".into(),
                    content: learned,
                })
                .await;
        }
        tracing::info!(target:"polar_dictate::latency",operation_id=request.operation_id,event="dictate.cleanup.context_ready",work_us=started.elapsed().as_micros() as u64);
        let operation_id = request.operation_id.clone();
        let lock_started = std::time::Instant::now();
        let mut state = self.state.lock().await;
        tracing::info!(target:"polar_dictate::latency",operation_id,event="dictate.cleanup.lock_acquired",work_us=started.elapsed().as_micros() as u64,wait_us=lock_started.elapsed().as_micros() as u64);
        let config = polar_transcreation::ExecutionConfig {
            prompts: self
                .settings
                .as_ref()
                .map(|s| s.load_voice().map(|v| v.prompts))
                .transpose()?
                .unwrap_or_default(),
            turn_ref: polar_inhouse_contract::InhouseBackendTurnRef {
                owner_id: self.owner.clone(),
                thread_id: format!("dictate:{}", recording_id.unwrap_or(&request.operation_id)),
                inhouse_polar_id: "dictate".into(),
                request_message_id: request.operation_id.clone(),
                backend_profile_id: "dictate-cleanup".into(),
            },
            model: Some(self.model.clone()),
            timeout: Duration::from_secs(8),
            max_text_bytes: 64 * 1024,
            context_window_tokens: 128_000,
            reserve_tokens: 16_000,
        };
        let result = if let Some(id) = recording_id {
            state.session.bind_scope(id);
            let AdamCleanupState { runner, session } = &mut *state;
            polar_transcreation::edit_in_session_observed(
                runner, session, request, config, observer,
            )
            .await
        } else {
            let scope = if matches!(
                request.edit,
                polar_transcreation::EditKind::CleanupTranslateEnglish { .. }
            ) {
                "manual-english"
            } else {
                "manual-cleanup"
            };
            let scope = format!(
                "{}:{}:{}:{}:{}",
                self.owner,
                request.scope.as_deref().unwrap_or(&request.operation_id),
                request.project.as_deref().unwrap_or(""),
                scope,
                rules_revision
            );
            state.session.bind_scope(&scope);
            let AdamCleanupState { runner, session } = &mut *state;
            polar_transcreation::edit_in_session_observed(
                runner, session, request, config, observer,
            )
            .await
        };
        tracing::info!(target: "polar_dictate::latency", operation_id, event="dictate.cleanup",
            work_us=started.elapsed().as_micros() as u64, failed=result.is_err(), "Dictate processing stage");
        Ok(result?.text)
    }
}
