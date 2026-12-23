//! Standalone composition. Embedded Polar injects its owner-bound runtime and
//! never loads the daemon user's personal Codex credentials.
use crate::native_account as auth;
mod learning;
pub(crate) mod profiles;
mod cleanup;
pub use cleanup::AdamCleanup;
mod preview;

use anyhow::{Context, Result};
use polar_dictate::{
    runtime::{DictateRuntime, TranscriptCleanup},
    DictateStore,
};
use polar_voice::{VoiceRuntime, VoiceRuntimeConfig};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;

pub use polar_station_protocol::DICTATE_EXTENSION as EXTENSION;
pub struct DictateResources {
    pub owner: String,
    pub voice: Arc<VoiceRuntime>,
    pub adam_credentials: Arc<dyn polar_inhouse_backend_adam::AdamOAuthCredentialResolver>,
    pub on_mount: Option<Box<dyn FnOnce(Arc<DictateRuntime>) + Send>>,
}
pub struct DictateHost {
    settings: Option<polar_station_store_sqlite::SettingsRepository>,
    pub runtime: Arc<DictateRuntime>,
    account: Option<Arc<auth::NativeAccount>>,
    login: Mutex<Option<(codex_login::ShutdownHandle, tokio::task::JoinHandle<()>)>>,
    worker: Option<tokio::task::JoinHandle<()>>,
    learning: Option<Arc<polar_transcreation::learning::LearningRuntime>>,
    learning_worker: Option<tokio::task::JoinHandle<()>>,
}
impl Drop for DictateHost {
    fn drop(&mut self) {
        if let Some(task) = &self.learning_worker {
            task.abort();
        }
        if let Some(worker) = &self.worker {
            worker.abort();
        }
        if let Some((cancel, task)) = self.login.get_mut().take() {
            cancel.shutdown();
            task.abort();
        }
    }
}
pub fn codex_runtime(credentials:Arc<polar_voice_provider_codex::CodexVoiceProvider>,maximum_host_concurrency:usize)->Arc<VoiceRuntime> {
    Arc::new(VoiceRuntime::new(
        Arc::new(polar_voice_provider_codex::dictate::CodexDictateProvider::new(credentials.clone())),
        VoiceRuntimeConfig { maximum_host_concurrency, maximum_stream_packets:30_000, provider_timeout:Duration::from_secs(100), ..Default::default() },
    ).with_streaming_provider(credentials))
}
impl DictateHost {
    pub fn embedded(runtime: Arc<DictateRuntime>) -> Self {
        Self {
            settings: None,
            runtime,
            account: None,
            login: Mutex::new(None),
            worker: None,
            learning: None,
            learning_worker: None,
        }
    }
    pub async fn from_resources(
        database: PathBuf,
        settings: polar_station_store_sqlite::SettingsRepository,
        resources: DictateResources,
    ) -> Result<Self> {
        anyhow::ensure!(settings.service_owner() == Some(resources.owner.as_str()), "Voice owner does not match Host settings");
        let recovery = settings.clone();
        if !matches!(tokio::task::spawn_blocking(move || crate::ai_services::recover_staged_key(&recovery)).await, Ok(Ok(()))) {
            tracing::warn!("API key cleanup deferred. Existing assignments are unchanged.");
        }
        let store = Arc::new(polar_dictate_store_sqlite::SqliteDictateStore::open(
            database,
            resources.owner.clone(),
        )?);
        store.recover().await?;
        let voice_settings = settings.clone();
        let learning = Arc::new(polar_transcreation::learning::LearningRuntime::new(
            Arc::new(polar_station_store_sqlite::SqliteLearningStore(settings.shared_database())),
            Arc::new(learning::AdamLearning::new(resources.owner.clone(), resources.adam_credentials.clone(),settings.clone())?),
        ));
        let resolver = profiles::Resolver::new(settings.clone(),resources.voice.clone(),resources.owner.clone(),learning.clone());
        let cleanup=AdamCleanup::new(resources.owner,resources.adam_credentials)?.with_settings(settings.clone()).with_learning(learning.clone());
        let runtime = DictateRuntime::new(store, resources.voice)
            .with_profiles(Arc::new(resolver))
            .with_voice_settings(Arc::new(move || Ok(voice_settings.load_voice()?)))
            .with_cleanup(Arc::new(cleanup));
        let learner=learning.clone();
        let learning_worker=tokio::spawn(async move {
            if let Err(error)=learner.run().await {tracing::error!(%error,"Automatic learning worker stopped");}
        });
        let runtime = Arc::new(runtime);
        if let Some(mount) = resources.on_mount {
            mount(runtime.clone());
        }
        let service = runtime.clone();
        let worker = tokio::spawn(async move {
            if service.run().await.is_err() {
                tracing::error!("Dictate storage worker stopped; saved audio retained");
            }
        });
        Ok(Self {
            settings: Some(settings),
            runtime,
            account: None,
            login: Mutex::new(None),
            worker: Some(worker),
            learning: Some(learning),
            learning_worker: Some(learning_worker),
        })
    }
    pub async fn standalone(
        database: PathBuf,
        settings: polar_station_store_sqlite::SettingsRepository,
        home: PathBuf,
        owner: String,
    ) -> Result<Self> {
        let account = Arc::new(auth::NativeAccount::open(home).await?);
        let credentials = Arc::new(polar_voice_provider_codex::CodexVoiceProvider::from_auth_manager(account.manager.clone()));
        let voice=codex_runtime(credentials,3);
        let mut service = Self::from_resources(
            database,
            settings,
            DictateResources {
                owner: owner.clone(),
                voice,
                adam_credentials: account.clone(),
                on_mount: None,
            },
        )
        .await?;
        service.account = Some(account);
        Ok(service)
    }
    pub async fn request(&self, payload: Value) -> Result<Value> {
        fn public_settings(mut saved: polar_dictate::VoiceSettings) -> Result<Value> {
            for provider in &mut saved.profiles.providers {
                provider.credential_ref=None;
            }
            Ok(serde_json::to_value(saved)?)
        }
        match payload.get("op").and_then(Value::as_str) {
            Some("voice_profiles" | "voice_profile_update" | "voice_profile_test" | "ai_services" | "ai_models" | "ai_profile_save" | "ai_connection_save" | "ai_disable_connection" | "ai_disable_profile" | "ai_select") => {
                let settings = self.settings.as_ref().context("Voice settings belong to the capture Host")?;
                let result = crate::ai_services::request(settings, &payload).await?;
                if matches!(payload["op"].as_str(),Some("voice_profile_update"|"ai_profile_save"|"ai_connection_save"|"ai_disable_connection"|"ai_disable_profile"|"ai_select")) { self.runtime.settings_changed(); }
                Ok(result)
            }
            Some("learn_refine") => {
                let sample: polar_transcreation::learning::LearningSample =
                    serde_json::from_value(payload["sample"].clone())?;
                // Unattributed manual edits must not fall back to account learning.
                if sample.refinement.editor.is_none() {
                    if let Some(settings) = &self.settings {
                        if settings.services()?.selection.editing.is_some() {
                            return Ok(json!({"stored":false}));
                        }
                    }
                }
                self.learning
                    .as_ref()
                    .context("Automatic learning is unavailable on this Host")?
                    .admit(sample)
                    .map_err(anyhow::Error::msg)?;
                Ok(json!({"stored":true}))
            }
            Some("refine_learning") => Ok(serde_json::to_value(
                self.learning
                    .as_ref()
                    .context("Automatic learning is unavailable on this Host")?
                    .state()
                    .map_err(anyhow::Error::msg)?,
            )?),
            Some("refine_learning_update") => {
                let change = polar_transcreation::learning::LearningChange::Configure {
                    expected_revision: payload["revision"]
                        .as_u64()
                        .context("Missing learning revision")?,
                    enabled: payload["enabled"]
                        .as_bool()
                        .context("Missing learning enabled state")?,
                    retire: payload["retire"]
                        .as_u64()
                        .map(usize::try_from)
                        .transpose()?,
                    clear: payload["clear"].as_bool().unwrap_or(false),
                    now_ms: now_ms(),
                };
                Ok(serde_json::to_value(
                    self.learning
                        .as_ref()
                        .context("Automatic learning is unavailable on this Host")?
                        .configure(change)
                        .map_err(anyhow::Error::msg)?,
                )?)
            }
            Some("voice_settings") => public_settings(
                self.settings
                    .as_ref()
                    .context("Voice device settings belong to the local capture Host")?
                    .load_voice()?,
            ),
            Some("reference_policy") => {
                let settings = self.settings.as_ref().context("Voice settings belong to the local Host")?.load_voice()?;
                Ok(serde_json::to_value(self.runtime.reference_policy(&settings))?)
            }
            Some("voice_output_modes") => {
                Ok(json!({"choices":polar_dictate::DictateOutputMode::choices()}))
            }
            Some("voice_output_mode_update") => {
                let repository = self
                    .settings
                    .as_ref()
                    .context("Voice settings belong to the local Host")?;
                let mut settings = repository.load_voice()?;
                let mode = serde_json::from_value(payload["mode"].clone())?;
                settings.set_output_mode(mode);
                let saved = repository.update_voice(settings.revision, settings)?;
                self.runtime.settings_changed();
                public_settings(saved)
            }
            Some("voice_retention_update") => {
                let repository = self
                    .settings
                    .as_ref()
                    .context("Voice settings belong to the local Host")?;
                let mut settings = repository.load_voice()?;
                settings.retention = serde_json::from_value(payload["retention"].clone())?;
                let saved = repository.update_voice(settings.revision, settings)?;
                self.runtime.settings_changed();
                public_settings(saved)
            }
            Some("voice_transcription_mode_update") => {
                let revision = payload
                    .get("revision")
                    .and_then(Value::as_u64)
                    .context("Missing Voice settings revision")?;
                let mode = serde_json::from_value(
                    payload
                        .get("mode")
                        .cloned()
                        .context("Missing transcription mode")?,
                )?;
                let saved = self
                    .settings
                    .as_ref()
                    .context("Voice device settings belong to the local capture Host")?
                    .update_voice_mode(revision, mode)?;
                self.runtime.settings_changed();
                public_settings(saved)
            }
            Some("voice_settings_update") => {
                let mut settings: polar_dictate::VoiceSettings = serde_json::from_value(
                    payload
                        .get("settings")
                        .cloned()
                        .context("Missing Voice settings")?,
                )?;
                let repository=self.settings.as_ref().context("Voice settings unavailable")?;
                settings.profiles=repository.load_voice()?.profiles;
                let saved=repository.update_voice(settings.revision, settings)?;
                self.runtime.settings_changed();
                public_settings(saved)
            }
            Some(op @ ("voice_status" | "voice_refresh")) => {
                let account = self.account.as_ref().context("Account settings are managed by this Polar Host")?;
                if op == "voice_refresh" && account.refresh().await? {
                    self.runtime.settings_changed();
                }
                let mut status = account.status().await?;
                status["setup_trial_verified"] = json!(self.runtime.store().setup_trial_verified().await?);
                Ok(status)
            }
            Some("voice_login") => {
                let account = self.account.as_ref()
                    .context("Sign in through this Polar Host's account settings")?.clone();
                let mut active = self.login.lock().await;
                if let Some((cancel, task)) = active.take() {
                    cancel.shutdown(); task.abort(); let _ = task.await;
                }
                let server = match account.login() {
                    Ok(server) => server,
                    Err(error) => {
                        account.set_login_status(auth::LoginStatus::Failed).await;
                        return Err(error);
                    }
                };
                let url = server.auth_url.clone();
                let cancel = server.cancel_handle();
                account.set_login_status(auth::LoginStatus::Pending).await;
                let runtime = self.runtime.clone();
                let task = tokio::spawn(async move {
                    let status = match server.block_until_done().await {
                        Ok(()) => match account.refresh().await {
                            Ok(_) => auth::LoginStatus::Succeeded,
                            Err(_) => auth::LoginStatus::Failed,
                        },
                        Err(_) => auth::LoginStatus::Failed,
                    };
                    account.set_login_status(status).await;
                    runtime.settings_changed();
                });
                *active = Some((cancel, task));
                Ok(json!({"authorization_url":url}))
            }
            Some("voice_cancel_login") => {
                let mut active = self.login.lock().await;
                if let Some((cancel, task)) = active.take() {
                    if !task.is_finished() {
                        cancel.shutdown(); task.abort(); let _ = task.await;
                        if let Some(account) = &self.account {
                            account.set_login_status(auth::LoginStatus::Cancelled).await;
                            self.runtime.settings_changed();
                        }
                    }
                }
                Ok(json!({"cancelled":true}))
            }
            Some("input_sources") => {
                let id=payload["id"].as_str().ok_or_else(||anyhow::anyhow!("Missing operation"))?;
                let content=payload["content"].clone();
                anyhow::ensure!(id.len()<=128 && content.to_string().len()<=128*1024,"Invalid captured input sources");
                self.runtime.record_input_sources(id,content).await;
                Ok(json!({"ok":true}))
            }
            Some("wait") => {
                let request = serde_json::from_value(payload)?;
                let polar_dictate::api::Response::Recording { recording } =
                    self.runtime.dispatch(request).await?
                else {
                    anyhow::bail!("Invalid Dictate wait response");
                };
                Ok(serde_json::to_value(recording)?)
            }
            _ => {
                // create_configured applies output and context policy from the
                // same snapshot as both profiles. Preserve a per-recording opt-out.
                let request = serde_json::from_value(payload)?;
                Ok(serde_json::to_value(self.runtime.dispatch(request).await?)?)
            }
        }
    }
}
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

