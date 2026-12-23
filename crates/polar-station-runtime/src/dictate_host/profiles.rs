//! Dictate adapter. Catalog writes, credentials and text assembly live in AI services.
use super::*;
use crate::ai_services;
use polar_dictate::runtime::ProfileResolver;
use polar_inhouse_backend_adam::parse_adam_agent_config;
use polar_station_settings::ai_services::{Connection, ServiceProfile};
use polar_station_store_sqlite::SettingsRepository;
use polar_voice_profile::{Binding, Profile, Provider};
use polar_voice_provider_openai_compatible::AudioTranscriptions;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex as Lock};




type Pool<T> = Lock<HashMap<(String, u64, Option<[u8; 32]>), Arc<T>>>;
pub(super) struct Resolver {
    settings: SettingsRepository,
    voice: Arc<VoiceRuntime>,
    owner: String,
    learning: Arc<polar_transcreation::learning::LearningRuntime>,
    batch: Pool<VoiceRuntime>,
    editors: Pool<AdamCleanup>,
}
impl Resolver {
    pub fn new(
        settings: SettingsRepository,
        voice: Arc<VoiceRuntime>,
        owner: String,
        learning: Arc<polar_transcreation::learning::LearningRuntime>,
    ) -> Self {
        Self {
            settings,
            voice,
            owner,
            learning,
            batch: Lock::default(),
            editors: Lock::default(),
        }
    }
    fn resolve<T>(
        &self,
        b: &Binding,
        asr: bool,
        cache: &Pool<T>,
        create: impl FnOnce(&Connection, &ServiceProfile, Option<&str>) -> Result<T>,
    ) -> Result<Arc<T>> {
        // Resolve before any cache hit, including credentials removed outside Station.
        let state = self.settings.services()?;
        let (provider, profile) = state.catalog.resolve(b, asr).map_err(anyhow::Error::msg)?;
        let secret = ai_services::key(provider)?;
        let token = secret.as_ref().map(|v| v.as_str());
        let id = (
            b.id.clone(),
            b.revision,
            token.map(|v| Sha256::digest(v.as_bytes()).into()),
        );
        let mut cache = cache
            .lock()
            .map_err(|_| anyhow::anyhow!("Profile cache unavailable"))?;
        if let Some(runtime) = cache.get(&id) {
            return Ok(runtime.clone());
        }
        let runtime = Arc::new(create(provider, profile, token)?);
        cache.retain(|_, r| Arc::strong_count(r) > 1);
        cache.insert(id, runtime.clone());
        Ok(runtime)
    }
}
impl ProfileResolver for Resolver {
    fn voice(&self, b: &Binding) -> Result<Arc<VoiceRuntime>> {
        self.resolve(b, true, &self.batch, |c, p, token| {
            let provider = Provider {
                id: c.binding.id.clone(),
                adapter: p.adapter,
                base_url: c.base_url.clone(),
                credential_ref: c.credential_ref.clone(),
            };
            let profile = Profile {
                id: p.binding.id.clone(),
                provider_id: provider.id.clone(),
                model: p.model.clone(),
                format: p.format.context("Missing audio format")?,
                revision: p.binding.revision,
            };
            let client = AudioTranscriptions::new(&provider, &profile, token)?;
            Ok(self.voice.for_batch_provider(Arc::new(client)))
        })
    }
    fn editor(&self, b: &Binding) -> Result<Arc<dyn TranscriptCleanup>> {
        Ok(
            self.resolve(b, false, &self.editors, |provider, profile, token| {
                Ok(AdamCleanup::direct(
                    self.owner.clone(),
                    (profile.binding.id.clone(), profile.binding.revision),
                    profile.model.clone(),
                    ai_services::runner(provider, profile, token, "dictate")?,
                )
                .with_settings(self.settings.clone())
                .with_learning(self.learning.clone()))
            })?,
        )
    }
}

pub(super) fn account_config(task: &str) -> Result<polar_inhouse_backend_adam::AdamAgentConfig> {
    Ok(parse_adam_agent_config(
        task,
        r#"{"llm_connection_mode":"openai","model":"gpt-6-luna","reasoning_effort":"low","max_tool_iterations":1}"#,
    )?)
}






