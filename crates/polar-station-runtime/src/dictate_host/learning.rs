//! Thin Adam execution adapter. Sample lifecycle and rule policy are Transcreation-owned.
use super::*;
use polar_transcreation::learning::{LearningModel, LearningSample, Replacement};
pub(super) struct AdamLearning {
    settings: polar_station_store_sqlite::SettingsRepository,
    model: String,
    state: Mutex<polar_inhouse_backend_adam::AdamAgentRunner>,
    owner: String,
}
impl AdamLearning {
    pub fn new(
        owner: String,
        credentials: Arc<dyn polar_inhouse_backend_adam::AdamOAuthCredentialResolver>,
        settings: polar_station_store_sqlite::SettingsRepository,
    ) -> Result<Self> {
        let config = profiles::account_config("transcreation-learning")?;
        Ok(Self {
            owner,
            settings,
            model: config.backend.model.clone(),
            state: Mutex::new(
                polar_inhouse_backend_adam::AdamAgentRunner::new(config)
                    .with_oauth_credential_resolver(credentials),
            ),
        })
    }
}
#[async_trait::async_trait]
impl LearningModel for AdamLearning {
    async fn infer(&self, sample: &LearningSample) -> Result<Vec<Replacement>, String> {
        let mut direct;
        let mut account;
        let (runner, model) = if let Some((id, revision)) = &sample.refinement.editor {
            let settings = self.settings.load_voice().map_err(|e| e.to_string())?;
            let binding = polar_voice_profile::Binding {
                id: id.clone(),
                revision: *revision,
            };
            let (provider, profile) = settings
                .profiles
                .resolve(&binding, false)
                .map_err(|e| e.to_string())?;
            direct = profiles::runner(provider, profile, "transcreation-learning")
                .map_err(|e| e.to_string())?;
            (&mut direct, profile.model.clone())
        } else {
            account = self.state.lock().await;
            (&mut *account, self.model.clone())
        };
        let result = polar_transcreation::edit(
            runner,
            polar_transcreation::EditRequest {
                project: sample.refinement.project.clone(),
                scope: None,
                operation_id: sample.intent.clone(),
                base_revision: 0,
                original: sample.final_text.clone(),
                edit: polar_transcreation::EditKind::LearnPreferences {
                    original: sample.refinement.original.clone(),
                    refined: sample.refinement.refined.clone(),
                },
            },
            polar_transcreation::ExecutionConfig {
                prompts: Default::default(),
                turn_ref: polar_inhouse_contract::InhouseBackendTurnRef {
                    owner_id: self.owner.clone(),
                    thread_id: format!("refine-learning:{}", sample.intent),
                    inhouse_polar_id: "transcreation-learning".into(),
                    request_message_id: sample.intent.clone(),
                    backend_profile_id: "transcreation-learning".into(),
                },
                model: Some(model),
                timeout: Duration::from_secs(30),
                max_text_bytes: 64 * 1024,
                context_window_tokens: 128000,
                reserve_tokens: 16000,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        serde_json::from_str(&result.text).map_err(|e| e.to_string())
    }
}
