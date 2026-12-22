//! Host-only resolution. Clients can select names, never supply a credential reference.
use super::*;
use crate::host_identity::{random_uuid_v4, CredentialStore, PlatformCredentialStore};
use polar_dictate::runtime::ProfileResolver;
use polar_inhouse_backend_adam::{parse_adam_agent_config, AdamAgentRunner};
use polar_station_store_sqlite::SettingsRepository;
use polar_voice_profile::{Adapter, Binding, Profile, Provider};
use polar_voice_provider_openai_compatible::AudioTranscriptions;
use std::{collections::HashMap, sync::Mutex as Lock};
use zeroize::Zeroizing;

const SERVICE: &str = "com.polarealm.PolarStation.voice.api";

fn key(provider: &Provider) -> Result<Option<Zeroizing<String>>> {
    let Some(id) = provider.credential_ref.clone() else {
        return Ok(None);
    };
    // Secret Service's synchronous implementation owns its own async runtime.
    std::thread::spawn(move || PlatformCredentialStore.load(SERVICE, &id))
        .join()
        .map_err(|_| anyhow::anyhow!("Credential service failed"))??
        .map(Zeroizing::new)
        .map(Some)
        .context("API key unavailable")
}

pub(super) fn runner(
    provider: &Provider,
    profile: &Profile,
    task: &str,
) -> Result<AdamAgentRunner> {
    use polar_inhouse_model::configuration::{
        Configuration, ConnectionKind, Harness, Profile as ModelProfile, Provider as ModelProvider,
    };
    let (kind, transport) = match provider.adapter {
        Adapter::Responses => (
            ConnectionKind::OpenaiResponses,
            "openai_compatible_responses",
        ),
        Adapter::ChatCompletions => (ConnectionKind::OpenaiChat, "openai_compatible_chat"),
        _ => anyhow::bail!("Choose a text API"),
    };
    let config = Configuration {
        revision: profile.revision,
        harnesses: vec![Harness {
            id: "adam".into(),
            name: "Adam".into(),
            driver: "adam".into(),
            enabled: true,
            settings: serde_json::from_value(json!({"max_tool_iterations":1}))?,
        }],
        providers: vec![ModelProvider {
            id: provider.id.clone(),
            name: provider.id.clone(),
            enabled: true,
            kind,
            settings: serde_json::from_value(
                json!({"llm_connection_mode":"llama","llama_transport":transport,"base_url":provider.base_url}),
            )?,
        }],
        profiles: vec![ModelProfile {
            id: profile.id.clone(),
            name: profile.id.clone(),
            enabled: true,
            harness_id: "adam".into(),
            provider_id: Some(provider.id.clone()),
            created_at: 0,
            updated_at: 0,
            settings: serde_json::from_value(json!({"model":profile.model}))?,
        }],
    };
    let resolved = config.resolve(&profile.id).map_err(anyhow::Error::msg)?;
    let config = parse_adam_agent_config(task, &resolved.backend_config_json)?;
    Ok(AdamAgentRunner::direct_api(
        config,
        key(provider)?.as_ref().map(|s| s.as_str()),
    )?)
}

type Pool<T> = Lock<HashMap<(String, u64), Arc<T>>>;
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
        create: impl FnOnce(&Provider, &Profile) -> Result<T>,
    ) -> Result<Arc<T>> {
        let id = (b.id.clone(), b.revision);
        let mut cache = cache
            .lock()
            .map_err(|_| anyhow::anyhow!("Profile cache unavailable"))?;
        if let Some(runtime) = cache.get(&id) {
            return Ok(runtime.clone());
        }
        let settings = self.settings.load_voice()?;
        let (provider, profile) = settings.profiles.resolve(b, asr)?;
        let runtime = Arc::new(create(provider, profile)?);
        cache.retain(|_, r| Arc::strong_count(r) > 1);
        cache.insert(id, runtime.clone());
        Ok(runtime)
    }
}
impl ProfileResolver for Resolver {
    fn voice(&self, b: &Binding) -> Result<Arc<VoiceRuntime>> {
        self.resolve(b, true, &self.batch, |provider, profile| {
            let client = AudioTranscriptions::new(
                provider,
                profile,
                key(provider)?.as_ref().map(|k| k.as_str()),
            )?;
            Ok(self.voice.for_batch_provider(Arc::new(client)))
        })
    }
    fn editor(&self, b: &Binding) -> Result<Arc<dyn TranscriptCleanup>> {
        Ok(self.resolve(b, false, &self.editors, |provider, profile| {
            Ok(AdamCleanup::direct(
                self.owner.clone(),
                (profile.id.clone(), profile.revision),
                profile.model.clone(),
                runner(provider, profile, "dictate")?,
            )
            .with_settings(self.settings.clone())
            .with_learning(self.learning.clone()))
        })?)
    }
}

fn view(settings: &polar_dictate::VoiceSettings) -> Value {
    let c = &settings.profiles;
    let mut choices = vec![
        json!({"name":"","label":"Codex","kind":"asr"}),
        json!({"name":"","label":"OpenAI (account)","kind":"editing"}),
    ];
    for p in &c.profiles {
        if let Some(provider) = c.providers.iter().find(|v| v.id == p.provider_id) {
            choices.push(json!({"name":p.id,"label":p.id,"kind":if provider.adapter==Adapter::AudioTranscriptions{"asr"}else{"editing"},"adapter":provider.adapter,"base_url":provider.base_url,"model":p.model,"format":p.format,"has_key":provider.credential_ref.is_some()}));
        }
    }
    json!({"revision":settings.revision,"asr":c.asr.as_deref().unwrap_or_default(),"editing":c.editing.as_deref().unwrap_or_default(),"choices":choices,
 "adapters":[{"id":"audio_transcriptions","label":"Audio Transcriptions"},{"id":"responses","label":"Responses"},{"id":"chat_completions","label":"Chat Completions"}],
 "hint":"Audio and text use separate destinations. For private processing, select both APIs or turn off refinement. Account editing sends text to OpenAI. Use HTTPS outside trusted networks. Leave the key blank for unauthenticated servers. Test checks /models only."})
}
pub(super) async fn request(repo: &SettingsRepository, payload: &Value) -> Result<Value> {
    let mut settings = repo.load_voice()?;
    let op = payload["op"].as_str().unwrap_or_default();
    if op == "voice_profiles" {
        return Ok(view(&settings));
    }
    let get = |name: &str| payload[name].as_str().unwrap_or_default().trim();
    let c = &mut settings.profiles;
    let revision = settings.revision;
    let test = op == "voice_profile_test";
    if !test {
        anyhow::ensure!(
            payload["revision"].as_u64() == Some(revision),
            "Settings changed. Refresh and retry."
        );
    }
    let name = get("name");
    let asr = if test || payload.get("adapter").is_some() {
        let adapter: Adapter = serde_json::from_value(payload["adapter"].clone())?;
        let provider = Provider {
            id: if test { "test" } else { name }.into(),
            adapter,
            base_url: get("base_url").trim_end_matches('/').to_owned(),
            credential_ref: None,
        };
        provider.validate()?;
        let token = get("api_key");
        anyhow::ensure!(
            token.len() <= 8192 && !token.chars().any(char::is_control),
            "Invalid API key"
        );
        if test {
            let url = format!("{}/models", provider.base_url);
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(8))
                .build()?;
            let mut r = client.get(url);
            if !token.is_empty() {
                r = r.bearer_auth(token);
            }
            let mut response = r
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("API connection failed"))?;
            if response.status() == 404 || response.status() == 405 {
                return Ok(
                    json!({"message":"API reachable. No model list. Enter a model manually."}),
                );
            }
            anyhow::ensure!(
                response.status().is_success(),
                "Model list returned HTTP {}",
                response.status()
            );
            let mut body = Vec::new();
            while let Some(bytes) = response.chunk().await? {
                anyhow::ensure!(
                    body.len() + bytes.len() <= 1024 * 1024,
                    "Model list too large"
                );
                body.extend_from_slice(&bytes);
            }
            let info: Value = serde_json::from_slice(&body)?;
            let models: Vec<_> = info["data"]
                .as_array()
                .context("Invalid model list")?
                .iter()
                .filter_map(|v| v["id"].as_str())
                .filter(|s| s.len() <= 128)
                .take(64)
                .collect();
            return Ok(json!({"message":format!("Models: {}",models.join(", ")),"models":models}));
        }
        let profile = Profile {
            id: name.into(),
            provider_id: name.into(),
            model: get("model").into(),
            format: serde_json::from_value(
                payload.get("format").cloned().unwrap_or(json!("webm")),
            )?,
            revision: revision
                .checked_add(1)
                .context("Settings revision exhausted")?,
        };
        let asr = adapter == Adapter::AudioTranscriptions;
        anyhow::ensure!(
            !c.profiles.iter().any(|p| p.id == name),
            "Choose a new name. Saved profiles are immutable for recording retries."
        );
        c.profiles.push(profile);
        c.providers.push(provider);
        c.validate()?;
        if !token.is_empty() {
            let id = random_uuid_v4();
            let account = id.clone();
            let key = Zeroizing::new(token.to_owned());
            tokio::task::spawn_blocking(move || {
                PlatformCredentialStore.save(SERVICE, &account, &key)
            })
            .await??;
            c.providers.last_mut().unwrap().credential_ref = Some(id);
        }
        asr
    } else {
        match get("kind") {
            "asr" => true,
            "editing" => false,
            _ => anyhow::bail!("Unknown voice profile type"),
        }
    };
    let selection = (!name.is_empty()).then(|| name.to_owned());
    if asr {
        c.asr = selection;
        if c.asr.is_some() {
            settings.transcription_mode = polar_dictate::TranscriptionMode::Segmented;
        }
    } else {
        c.editing = selection;
    }
    settings.validate()?;
    Ok(view(&repo.update_voice(revision, settings)?))
}

pub(super) fn account_config(task: &str) -> Result<polar_inhouse_backend_adam::AdamAgentConfig> {
    Ok(parse_adam_agent_config(
        task,
        r#"{"llm_connection_mode":"openai","model":"gpt-6-luna","reasoning_effort":"low","max_tool_iterations":1}"#,
    )?)
}


