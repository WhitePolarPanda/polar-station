//! Host-owned credentials and purpose-specific assembly. No listener or routing policy.
mod management;
mod credentials;
pub(crate) use credentials::recover_staged_key;
use crate::host_identity::{CredentialStore, PlatformCredentialStore};
use anyhow::{Context, Result};
pub(crate) use management::request;
use polar_inhouse_backend_adam::{parse_adam_agent_config, AdamAgentRunner};
use polar_station_settings::ai_services::*;
use polar_station_store_sqlite::SettingsRepository;
use serde_json::{json, Value};
use std::time::Duration;
use zeroize::Zeroizing;

const SERVICE: &str = "com.polarealm.PolarStation.voice.api";

pub(crate) fn key(provider: &Connection) -> Result<Option<Zeroizing<String>>> {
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

pub(crate) fn runner(
    provider: &Connection,
    profile: &ServiceProfile,
    token: Option<&str>,
    task: &str,
) -> Result<AdamAgentRunner> {
    use polar_backend_profile::{
        compose, ConnectionKind, Harness, Profile as ModelProfile, Provider as ModelProvider,
    };
    let (kind, transport) = match profile.adapter {
        Adapter::Responses => (
            ConnectionKind::OpenaiResponses,
            "openai_compatible_responses",
        ),
        Adapter::ChatCompletions => (ConnectionKind::OpenaiChat, "openai_compatible_chat"),
        _ => anyhow::bail!("Choose a text API"),
    };
    let harness = Harness {
        id: "adam".into(),
        name: "Adam".into(),
        driver: "adam".into(),
        enabled: true,
        settings: serde_json::from_value(json!({"max_tool_iterations":1}))?,
    };
    let api = ModelProvider {
        id: provider.binding.id.clone(),
        name: provider.binding.id.clone(),
        enabled: true,
        kind,
        settings: serde_json::from_value(
            json!({"llm_connection_mode":"llama","llama_transport":transport,"base_url":provider.base_url}),
        )?,
    };
    let profile = ModelProfile {
        id: profile.binding.id.clone(),
        name: profile.binding.id.clone(),
        enabled: true,
        harness_id: "adam".into(),
        provider_id: Some(provider.binding.id.clone()),
        created_at: 0,
        updated_at: 0,
        settings: serde_json::from_value(json!({"model":profile.model}))?,
    };
    let resolved = compose(&profile, &harness, Some(&api)).map_err(anyhow::Error::msg)?;
    let config = parse_adam_agent_config(task, &Value::Object(resolved.settings).to_string())?;
    Ok(AdamAgentRunner::direct_api(config, token)?)
}

/// Resolve again at execution time, including delayed learning and summaries.
pub(crate) fn text(
    repo: &SettingsRepository,
    binding: &Binding,
    task: &str,
) -> Result<(AdamAgentRunner, String)> {
    let state = repo.services()?;
    let (connection, profile) = state
        .catalog
        .resolve(binding, false)
        .map_err(anyhow::Error::msg)?;
    Ok((
        runner(
            connection,
            profile,
            key(connection)?.as_ref().map(|s| s.as_str()),
            task,
        )?,
        profile.model.clone(),
    ))
}

async fn models(base_url: &str, token: &str) -> Result<Value> {
    let url = format!("{}/models", base_url);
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
        return Ok(json!({"message":"API reachable. No model list. Enter a model manually."}));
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
    Ok(json!({"message":format!("Model list only: {}",models.join(", ")),"models":models}))
}
